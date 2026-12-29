#!/usr/bin/env python3
"""Exercise a macOS 0.1.32 -> 0.1.33 Core upgrade using only synthetic rows.

Run with baseline and candidate loppi-core binaries. No user data directory,
capture, provider credentials, model inference or network connection is needed.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_upgrade_lifecycle import rpc, wait_status

SANDBOX = ["/usr/bin/sandbox-exec", "-p",
           "(version 1)(allow default)(deny network-outbound (remote ip))(deny device-microphone)"]
OLD, NEW = 30, 31
(PERSON, MANUAL, AUTO, TASK, RANGE, BINDING, SAMPLE, JOB, OTHER, OTHER_MANUAL,
 OTHER_BINDING, OTHER_SAMPLE, AUTO_ORIGINAL, REVOKED, STALE, FAILED,
 AUTO_MISSING, AUTO_ZERO, AUTO_REVOKED, UNKNOWN, HIDDEN) = [
    str(uuid.UUID(int=i)) for i in range(1, 22)
]
MIGRATION = "voice_continuity_v1"
HISTORY = (AUTO, AUTO_MISSING, AUTO_ZERO)
NAMES = {PERSON: "fixture", OTHER: "fixture-other"}
SAMPLES = {PERSON: (SAMPLE, 1000), OTHER: (OTHER_SAMPLE, 10000)}


def wait(condition, description, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if condition():
            return
        time.sleep(0.15)
    raise RuntimeError(description)


def unit_vector(axis):
    # Disjoint synthetic values distinguish people, temporary work and revoked rows.
    return bytes(4 * axis) + struct.pack("<f", 1.0) + bytes((191 - axis) * 4)


def insert_sample(db, sample, owner, segment, binding, start, axis):
    db.execute("""INSERT INTO voice_samples VALUES(?,?,?,'microphone',?,?,
                  ?,'campplus-zh-v1',1,NULL)""",
               (sample, owner, segment, start, start + 4000, unit_vector(axis)))
    db.execute("INSERT INTO voice_sample_parts VALUES(?,?,?)", (sample, segment, binding))
    db.execute("INSERT INTO voice_sample_quality VALUES(?,'fixture',4000)", (sample,))


@contextlib.contextmanager
def core(binary, root):
    env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(root), CFFIXED_USER_HOME=str(root),
               TMPDIR=str(root)+"/", LOPPI_DATA_DIR=str(root),
               LOPPI_TEST_PARENT_PID=str(os.getpid()))
    child = subprocess.Popen([*SANDBOX, binary, "serve", "--on-demand"], env=env, cwd=root,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.PIPE)
    try:
        yield child
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=10)
        child.stderr.close()


def scalar(db, query, params=()):
    return db.execute(query, params).fetchone()[0]


def seed(db, interrupt):
    # Only after the baseline binary created the real Store and stopped.
    assert not scalar(db, "SELECT count(*) FROM core_migrations WHERE name=?", (MIGRATION,))
    db.executescript("""
        UPDATE service_state SET paused_intent=1,enabled_intent=0;
        UPDATE capture_guard SET recycle_audio=0;
        UPDATE cloud_queues SET configured=0,paused=1;
        INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,model_id,
            processor_version,started_ms,ended_ms,state,possible_charges,created_ms,updated_ms)
          VALUES('held','llm','candidate','w','v','fixture','fixture',0,5000,'processing',3,0,0);
        INSERT INTO candidate_windows(id,started_ms,ended_ms,input_hash,state)
          VALUES('w',0,5000,'v','processing');
    """)
    db.executemany("INSERT INTO people VALUES(?,?,1,1)", NAMES.items())
    db.execute("INSERT INTO manual_ranges VALUES(?,1000,30500,1,1)", (RANGE,))
    db.execute("""INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,
          model_id,processor_version,started_ms,ended_ms,state,source,created_ms,updated_ms)
        VALUES(?,'asr','range',?,'1','fixture','fixture',1000,30500,'complete','microphone',1,1)""",
               (TASK, RANGE))
    db.execute("""INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,
            model_id,processor_version,started_ms,ended_ms,state,source,created_ms,updated_ms,
            remote_id,submit_attempts)
          VALUES('pending_asr','asr','range',?,'1','fixture','manager',1000,30500,
                 'processing','microphone',1,1,'synthetic_remote',1)""", (RANGE,))
    for segment, binding, owner, origin, start in [
        (MANUAL, BINDING, PERSON, "manual", 1000),
        (AUTO, AUTO, PERSON, "automatic", 6000),
        (OTHER_MANUAL, OTHER_BINDING, OTHER, "manual", 10000),
        (AUTO_MISSING, AUTO_MISSING, PERSON, "automatic", 14000),
        (AUTO_ZERO, AUTO_ZERO, PERSON, "automatic", 18000),
        (AUTO_REVOKED, AUTO_REVOKED, PERSON, "automatic", 22000),
        (UNKNOWN, None, None, None, 26000),
        (HIDDEN, HIDDEN, PERSON, "automatic", 30000),
    ]:
        end = start + (500 if segment == HIDDEN else 4000)
        db.execute("INSERT INTO precise_segments VALUES(?,?,'microphone',?,?,'fixture',?,?)",
                   (segment, TASK, start, end, TASK, segment))
        if segment == AUTO_ZERO:
            # A local grouping can provide a visible speaker without any cloud group.
            db.execute("INSERT INTO local_speaker_assignments VALUES(?,?,1)", (segment, TASK+":"+segment))
        else:
            db.execute("INSERT INTO speaker_groups VALUES(?,?,?)", (TASK, segment, TASK+":"+segment))
        if segment == UNKNOWN:
            continue
        # A previous re-transcription moved the automatic binding to a new segment.
        original = AUTO_ORIGINAL if segment == AUTO else segment
        db.execute("""INSERT INTO speaker_bindings(id,original_segment_id,current_segment_id,
            person_id,source,started_ms,ended_ms,origin,state,created_ms,updated_ms)
          VALUES(?,?,?,?,'microphone',?,?,?,'active',1,1)""",
                   (binding, original, segment, owner, start, end, origin))
    db.execute("UPDATE speaker_bindings SET state='revoked' WHERE id=?", (AUTO_REVOKED,))
    db.execute("""INSERT INTO text_corrections(id,original_segment_id,anchor_segment_id,
                  current_segment_id,source,started_ms,ended_ms,text,state,created_ms,updated_ms,revision)
                  VALUES('correction',?,?,?,'microphone',1000,5000,'edited','active',1,1,1)""",
               (MANUAL, MANUAL, MANUAL))
    insert_sample(db, SAMPLE, PERSON, MANUAL, BINDING, 1000, 0)
    insert_sample(db, OTHER_SAMPLE, OTHER, OTHER_MANUAL, OTHER_BINDING, 10000, 1)
    insert_sample(db, REVOKED, PERSON, MANUAL, BINDING, 1000, 5)
    db.execute("UPDATE voice_samples SET revoked_ms=999 WHERE id=?", (REVOKED,))
    assert scalar(db,"SELECT length(vector) FROM voice_samples WHERE id=?",(REVOKED,)) == 768
    db.execute("""INSERT INTO voice_observations(segment_id,speaker_key,source,started_ms,
              ended_ms,state,vector,model_version,updated_ms)
           VALUES(?,'fixture','microphone',6000,10000,'ready',?,'campplus-zh-v1',1)""",
               (AUTO, unit_vector(2)))
    db.execute("INSERT INTO voice_observation_quality VALUES(?,4000,4000)", (AUTO,))
    db.execute("""INSERT INTO voice_observations(segment_id,speaker_key,source,started_ms,
              ended_ms,state,vector,model_version,updated_ms)
           VALUES(?,'fixture','microphone',18000,22000,'ready',?,'campplus-zh-v1',1)""",
               (AUTO_ZERO, unit_vector(4)))
    db.execute("INSERT INTO voice_observation_quality VALUES(?,0,0)", (AUTO_ZERO,))
    # v30 retained previously rejected embeddings. This segment was scored
    # but never assigned. It must not become a historical name or a template.
    db.execute("""INSERT INTO voice_observations(segment_id,speaker_key,source,started_ms,
              ended_ms,state,vector,model_version,updated_ms)
           VALUES(?,'fixture','microphone',26000,30000,'ready',?,'campplus-zh-v1',1)""",
               (UNKNOWN, unit_vector(7)))
    db.execute("INSERT INTO voice_observation_quality VALUES(?,4000,4000)", (UNKNOWN,))
    db.execute("""UPDATE voice_observations SET matched_generation=(
                  SELECT generation FROM identity_state WHERE id=1) WHERE state='ready'""")
    # Keep this interrupted query in backoff after recovery. Even a signed
    # bundle with a loaded model must not start extraction in the DB fixture.
    db.execute("""INSERT INTO voice_observations(segment_id,speaker_key,source,started_ms,
              ended_ms,state,updated_ms,available_ms)
           VALUES(?,'fixture','microphone',1000,5000,'processing',1,4102444800000)""", (MANUAL,))
    db.execute("INSERT INTO voice_enrollment_requests VALUES(?,?,?,1)",
               (JOB, PERSON, json.dumps([[MANUAL, BINDING]])))
    db.execute("""INSERT INTO voice_enrollments(id,person_id,source,bucket,started_ms,
                ended_ms,state,updated_ms,vector,score)
           VALUES(?,?,'microphone','fixture',1000,5000,'pending',1,?,4000)""",
               (JOB, PERSON, unit_vector(3)))
    db.execute("INSERT INTO voice_enrollment_parts VALUES(?,?,?,1000,5000)", (JOB, MANUAL, BINDING))
    db.execute("""INSERT INTO voice_enrollments(id,person_id,source,bucket,started_ms,
                ended_ms,state,updated_ms)
           VALUES(?,?,'microphone','fixture',1000,5000,'processing',1)""", (MANUAL, PERSON))
    db.execute("INSERT INTO voice_enrollment_parts VALUES(?,?,?,1000,5000)", (MANUAL, MANUAL, BINDING))
    # Old binding invalidation could mark the job stale after extraction
    # without clearing its temporary bytes. It is not a saved user sample.
    for job, state, code in [(STALE, 'stale', 'identity_changed'), (FAILED, 'unavailable', 'audio_quality')]:
        db.execute("""INSERT INTO voice_enrollments(id,person_id,source,bucket,started_ms,
                    ended_ms,state,error_code,updated_ms,vector,score)
               VALUES(?,?,'microphone','fixture',1000,5000,?,?,1,?,4000)""",
                   (job, PERSON, state, code, unit_vector(6)))
    # Query the view installed by the real v30 binary. Each 4s speaker
    # exceeds the old 5% cut, the isolated 500ms speaker did not.
    assert db.execute("""SELECT segment_id,person_id,person_origin
        FROM precise_identity_projection ORDER BY segment_id""").fetchall() == sorted([
            (MANUAL, PERSON, "manual"), (OTHER_MANUAL, OTHER, "manual"),
            (AUTO_REVOKED, None, None), (UNKNOWN, None, None), (HIDDEN, None, None),
            *((segment, PERSON, "automatic") for segment in HISTORY)])
    if interrupt:
        # Abort at the final write to check rollback of history preservation and cleanup.
        db.execute(f"""CREATE TRIGGER interrupt_migration BEFORE INSERT ON core_migrations
            WHEN NEW.name='{MIGRATION}'
            BEGIN SELECT RAISE(ABORT,'fixture_stop_continuity'); END""")
    db.commit()


def snapshot(db):
    tables = ("text_corrections", "voice_samples", "voice_sample_parts", "voice_sample_quality",
              "speaker_bindings", "precise_segments", "speaker_groups", "manual_ranges",
              "voice_observations", "voice_observation_quality", "voice_enrollments",
              "voice_enrollment_parts", "voice_enrollment_requests", "identity_state", "people")
    rows = {table: db.execute(f"SELECT * FROM {table} ORDER BY rowid").fetchall() for table in tables}
    # The marker table itself may be created outside the migration transaction.
    exists = scalar(db, "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='voice_historical_bindings'")
    rows["voice_historical_bindings"] = db.execute(
        "SELECT binding_id,person_id FROM voice_historical_bindings ORDER BY binding_id").fetchall() if exists else []
    return rows


def check_migrated(db, before, retained):
    assert scalar(db, "SELECT count(*) FROM core_migrations WHERE name=?", (MIGRATION,)) == 1
    after = snapshot(db)
    for table in ("text_corrections", "precise_segments", "speaker_groups", "manual_ranges",
                  "people", "voice_enrollment_parts"):
        assert after[table] == before[table], table

    # v30 may lack explicit AddVoiceSample receipts. Live templates must remain
    # byte-identical and active. Tombstones must never recover their vector.
    assert len(after["voice_samples"]) == len(before["voice_samples"])
    for old, row in zip(before["voice_samples"], after["voice_samples"]):
        assert old[:6] == row[:6] and old[7:9] == row[7:9]
        if old[0] == REVOKED:
            assert row[6] == b"" and row[9] == old[9] == 999
        elif old[1] in retained:
            assert row == old and row[9] is None
        else:
            assert row[6] == b"" and row[9] > 0
    for table in ("voice_sample_parts", "voice_sample_quality"):
        assert after[table] == before[table], table
    jobs = db.execute("""SELECT id,person_id,state,error_code,vector,score FROM voice_enrollments
                         ORDER BY id""").fetchall()
    expected = [(job, PERSON, "stale", "identity_changed", None, None) for job in (MANUAL, JOB, STALE)]
    assert jobs == expected + [(FAILED, PERSON, "unavailable", "audio_quality", None, None)]
    # The new matcher may replay old matched observations but must not
    # rewrite their template or keep an embedding after its last owner leaves.
    ready = db.execute("""SELECT segment_id,vector FROM voice_observations
                          WHERE state='ready' OR vector IS NOT NULL ORDER BY segment_id""").fetchall()
    assert ready == ([(AUTO, unit_vector(2)), (AUTO_ZERO, unit_vector(4))] if PERSON in retained else [])
    assert not scalar(db, "SELECT count(*) FROM voice_observations WHERE segment_id=?", (UNKNOWN,))
    assert after["voice_observation_quality"] == [
        row for row in before["voice_observation_quality"] if row[0] in HISTORY and PERSON in retained]
    for table in ("voice_enrollment_requests", "cloud_credential_refs",
                  "recording_sessions", "audio_blocks"):
        assert scalar(db, f"SELECT count(*) FROM {table}") == 0, table
    expected_names = [(MANUAL, PERSON, NAMES[PERSON], "manual"),
                      (OTHER_MANUAL, OTHER, NAMES[OTHER], "manual"),
                      (AUTO_REVOKED, None, None, None), (UNKNOWN, None, None, None),
                      (HIDDEN, None, None, None)]
    for segment in HISTORY:
        expected_names.append((segment, PERSON, NAMES[PERSON], "automatic") if PERSON in retained
                              else (segment, None, None, None))
    assert db.execute("""SELECT segment_id,person_id,person_name,person_origin
                         FROM precise_identity_projection ORDER BY segment_id""").fetchall() == sorted(expected_names)
    assert dict(after["voice_historical_bindings"]) == (
        {segment: PERSON for segment in HISTORY} if PERSON in retained else {})
    mutable = {HIDDEN} if PERSON in retained else {HIDDEN, *HISTORY}
    assert [row for row in after["speaker_bindings"] if row[0] not in mutable] == [
        row for row in before["speaker_bindings"] if row[0] not in mutable]
    if PERSON not in retained:
        assert not scalar(db, """SELECT count(*) FROM speaker_bindings
            WHERE origin='automatic' AND state='active' AND id!=?""", (HIDDEN,))
    assert scalar(db, "SELECT text FROM text_corrections WHERE state='active' AND current_segment_id=?",
                  (MANUAL,)) == "edited"
    assert scalar(db, "SELECT count(*) FROM cloud_queues WHERE paused=1 AND configured=0") == 2
    assert db.execute("""SELECT state,possible_charges,error_code,submit_attempts
                          FROM cloud_tasks WHERE id='held'""").fetchone() == (
        "failed", 3, "paid_retry_exhausted", 0)
    assert db.execute("""SELECT state,remote_id,submit_attempts FROM cloud_tasks
                          WHERE id='pending_asr'""").fetchone() == ("submitted", "synthetic_remote", 1)
    assert scalar(db, "PRAGMA integrity_check") == "ok"
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    return after


def check_people(root, retained):
    reply = rpc(root, NEW, dict(type="people"))
    assert set(reply) == {"id", "type", "people"} and len(reply["people"]) == len(NAMES)
    people = {p["id"]: p for p in reply["people"]}
    visible = {}
    for owner, (sample, start) in SAMPLES.items():
        person = people[owner]
        assert set(person) == {"id", "display_name", "sample_count", "enrollment_pending",
                               "created_ms", "revision"}
        assert person["display_name"] == NAMES[owner] and person["created_ms"] == 1
        assert not person["enrollment_pending"] and person["sample_count"] == int(owner in retained)
        view = rpc(root, NEW, dict(type="voice_samples", person_id=owner))
        assert set(view) == {"id", "type", "samples"} and view["type"] == "voice_samples"
        revision = rpc(root, NEW, dict(type="object_revision", kind="sample", object_id=sample))
        if owner not in retained:
            assert view["samples"] == [] and revision["code"] == "revision_invalid"
            continue
        # The regular sample list exposes playback metadata, never vector bytes.
        row, = view["samples"]
        assert row == dict(id=sample, person_id=owner, source="microphone", started_ms=start,
                           ended_ms=start+4000, model_version="campplus-zh-v1", created_ms=1,
                           revision=revision["revision"], audio_available=False,
                           parts=[dict(started_ms=start, ended_ms=start+4000)])
        visible[owner] = row
    revoked = rpc(root, NEW, dict(type="object_revision", kind="sample", object_id=REVOKED))
    assert revoked["code"] == "revision_invalid"
    return visible


def remove_sample(root, retained, owner):
    row = check_people(root, retained)[owner]
    change = dict(type="remove_voice_sample", sample_id=row["id"], expected_revision=row["revision"])
    assert rpc(root, OLD, change)["code"] == "protocol_version"
    stale = dict(change, expected_revision=row["revision"] ^ 1)
    assert rpc(root, NEW, stale)["code"] == "revision_conflict"
    reply = rpc(root, NEW, change)
    assert reply["type"] == "person_changed" and reply["person_id"] == owner and not reply["deleted"]
    assert rpc(root, NEW, change)["type"] == "error"
    check_people(root, set(retained) - {owner})


def boot(binary, root, protocol, check=None):
    started = time.monotonic()
    with core(binary, root) as child:
        status = wait_status(root, protocol)["state"]
        elapsed = round((time.monotonic() - started) * 1000, 3)
        assert not status["enabled_intent"]
        other = OLD if protocol == NEW else NEW
        for version in [protocol, other]:
            assert rpc(root, version, {"type": "status"})["type"] == "status"
            live = rpc(root, version, {"type": "lifecycle", "action": "inspect"})
            assert not live["allow_capture"] and live["build"]["protocol_version"] == protocol
        assert rpc(root, other, {"type": "people"})["code"] == "protocol_version"
        if protocol == NEW:
            assert status["paused_intent"] and not status["storage"]["recycle_audio"]
            check(root)
            # Gallery mutation increments generation, then Core rescores historical
            # queries asynchronously. Do not race that publication on shutdown.
            with contextlib.closing(sqlite3.connect((root/"loppi.sqlite").as_uri()+"?mode=ro", uri=True)) as db:
                wait(lambda: not scalar(db, """SELECT count(*) FROM voice_observations
                    WHERE state='ready' AND matched_generation <
                    (SELECT generation FROM identity_state WHERE id=1)"""), "rescoring did not settle", 15)
        rpc(root, protocol, {"type": "quit"})
        assert child.wait(timeout=12) == 0
    return elapsed


def exercise(old, new, interrupt):
    with tempfile.TemporaryDirectory(prefix="loppi-upgrade033-", dir="/tmp") as tmp:
        root = Path(tmp).resolve()
        baseline_ms = boot(old, root, OLD)
        database = root / "loppi.sqlite"
        with contextlib.closing(sqlite3.connect(database)) as db:
            seed(db, interrupt)
            before = snapshot(db)
        if interrupt:
            with core(new, root) as child:
                _, error = child.communicate(timeout=15)
                assert child.returncode and b"fixture_stop_continuity" in error
            with contextlib.closing(sqlite3.connect(database)) as db:
                assert not scalar(db, "SELECT count(*) FROM core_migrations WHERE name=?", (MIGRATION,))
                assert snapshot(db) == before, "partial voice migration survived failure"
                db.execute("DROP TRIGGER interrupt_migration")
                db.commit()
        first_ms = boot(new, root, NEW, lambda r: check_people(r, NAMES))
        with contextlib.closing(sqlite3.connect(database)) as db:
            migrated = check_migrated(db, before, NAMES)
        repeat_ms = boot(new, root, NEW, lambda r: check_people(r, NAMES))
        with contextlib.closing(sqlite3.connect(database)) as db:
            assert snapshot(db) == migrated, "repeat startup changed identity records"

        boot(new, root, NEW, lambda r: remove_sample(r, NAMES, OTHER))
        with contextlib.closing(sqlite3.connect(database)) as db:
            remaining = check_migrated(db, before, {PERSON})
            assert remaining["identity_state"][0][1] > migrated["identity_state"][0][1]
            assert remaining["voice_historical_bindings"] == migrated["voice_historical_bindings"]
        boot(new, root, NEW, lambda r: remove_sample(r, {PERSON}, PERSON))
        with contextlib.closing(sqlite3.connect(database)) as db:
            cleared = check_migrated(db, before, set())
            assert cleared["identity_state"][0][1] > remaining["identity_state"][0][1]
        boot(new, root, NEW, lambda r: check_people(r, set()))
        with contextlib.closing(sqlite3.connect(database)) as db:
            assert snapshot(db) == cleared, "removed samples returned on restart"
        print(json.dumps(dict(interrupted=interrupt, baseline_ms=baseline_ms,
                              first_ms=first_ms, repeat_ms=repeat_ms,
                              active_templates=len(SAMPLES), prior_revocation_preserved=True,
                              historical_automatic_preserved=len(migrated["voice_historical_bindings"]),
                              old_hidden_stays_hidden=True, old_unknown_query_removed=True,
                              revoked_binding_not_revived=True, history_cleared_on_last_removal=True,
                              original_bytes_retained=True, direct_removals=2,
                              stale_jobs_preserved=3, expired_vectors_cleared=2, manual_history_preserved=True,
                              result="pass")), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()
    if not __debug__ or args.rounds < 1:
        parser.error("Assertions must be enabled and --rounds must be positive")
    for binary, version, protocol in [(args.baseline, "0.1.32", OLD), (args.candidate, "0.1.33", NEW)]:
        info = json.loads(subprocess.check_output([*SANDBOX, binary.resolve(), "--build-info"], timeout=10))
        assert info["component"] == "core" and info["version"] == version and info["protocol_version"] == protocol
        digest = hashlib.sha256()
        with binary.open("rb") as stream:
            while chunk := stream.read(1024 * 1024):
                digest.update(chunk)
        print(json.dumps(dict(build=info, sha256=digest.hexdigest())), flush=True)
    for scenario in [False, True]:
        for _ in range(args.rounds):
            exercise(args.baseline.resolve(), args.candidate.resolve(), scenario)
