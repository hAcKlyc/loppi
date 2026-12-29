"""Offline speaker attribution diagnostics. Only aggregate counts leave this process.

    python3 -B scripts/speaker_eval.py              # synthetic SQL comparison
    python3 -B scripts/speaker_eval.py --demo-input # example aligned decisions
    python3 -B scripts/speaker_eval.py --stdin      # one JSON array on stdin

Run once per *frozen* operating point on the identical reference timeline.
Supply only anonymous, authorized offline decisions. No audio, vectors, text,
names, model calls, manual corrections or links to the production store.

Split at every reference/prediction boundary and align duplicate tracks first.
Each row covers [start_ms,end_ms) once. Use contiguous rows from zero in each
meeting. Retain missing intervals and failed decisions. Meeting, turn (within
meeting) and anonymous label (within meeting/track) are positive integer IDs.
Reference IDs must be stable across meetings. Positive = enrolled and consenting,
negative = unknown. [] is silence, 2+ references is overlap. Include the tracks
attempted, even when capture failed. Each track carries a label (or null), stage
and an automatic person ID only when bound. "hidden" denotes an active binding
suppressed on read. Stage describes the original query, not the split duration.

This scores already aligned decisions. It cannot certify speaker independence,
data provenance, acoustic accuracy, resource budgets or release readiness.
"""

import argparse
import collections
import contextlib
import json
import math
from pathlib import Path
import re
import sqlite3
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
SOURCE = 'crates/loppi-core/src/knowledge.rs'
BASE = '68d95b9d7754ccac214941ad926b545ff6a8868c'
STAGES = {'no_capture', 'no_label', 'short', 'long', 'unusable', 'timeout',
          'rejected', 'hidden', 'visible'}
Counter = collections.Counter
defaultdict = collections.defaultdict


def projection(source, total, label, origin='automatic', *, evidence=1, historical=False):
    """Replay the production views. Every 3 s segment is synthetic. Only #1 is bound."""
    with contextlib.closing(sqlite3.connect(':memory:')) as db:
        db.executescript("""
            CREATE TABLE local_speaker_assignments(segment_id, group_id);
            CREATE TABLE precise_segments(id, speaker_scope, speaker_label, started_ms, ended_ms);
            CREATE TABLE speaker_groups(speaker_scope, speaker_label, group_id);
            CREATE TABLE speaker_bindings(id, current_segment_id, state, origin, person_id);
            CREATE TABLE voice_historical_bindings(binding_id PRIMARY KEY, person_id);
            CREATE TABLE people(id, display_name);
            CREATE TABLE voice_observations(segment_id, state, matched_generation);
            CREATE TABLE identity_state(id, generation);
            INSERT INTO identity_state VALUES(1,1);
            INSERT INTO speaker_groups VALUES('s','a','g'),('s','b','g');
            INSERT INTO people VALUES(1,'P');
        """)
        for view in ('precise_group_membership', 'precise_speaker_projection',
                     'precise_identity_projection'):
            creation, = re.findall(r'CREATE VIEW ' + view + r' AS\b[^;]+;', source)
            db.execute(creation)
        if evidence is not None:
            db.execute("INSERT INTO voice_observations VALUES(1,'ready',?)", [evidence])
        db.executemany("INSERT INTO precise_segments VALUES(?,'s',?,?,?)", [
            (i + 1, 'a' if 3 * i < label else 'b', 3000 * i, 3000 * (i + 1))
            for i in range(total // 3)])
        db.execute("INSERT INTO speaker_bindings VALUES(42,1,'active',?,1)", [origin])
        if historical:
            db.execute("INSERT INTO voice_historical_bindings VALUES(42,1)")
        rows = db.execute("""SELECT speaker,person_id,person_name,person_origin
                           FROM precise_identity_projection ORDER BY segment_id""").fetchall()
        if len(rows) != total // 3 or any(row[1:] != (None, None, None) for row in rows[1:]):
            raise ValueError('projection duplicated segments or propagated identity')
        speaker, person, name, projected_origin = rows[0]
        if (person, name, projected_origin) not in ((1, 'P', origin), (None, None, None)):
            raise ValueError('inconsistent projected identity fields')
        return dict(group=speaker, named=person is not None)


def cases(source):
    return {
        '9_of_300': projection(source, 300, 9),
        '15_of_300': projection(source, 300, 15),
        '9_of_150': projection(source, 150, 9),
        '15_of_600': projection(source, 600, 15),
        'manual': projection(source, 300, 9, 'manual', evidence=None),
        'history_stale': projection(source, 300, 15, evidence=0, historical=True),
        'history_without_observation': projection(source, 300, 15, evidence=None, historical=True),
        'stale': projection(source, 300, 15, evidence=0),
        'no_observation': projection(source, 300, 15, evidence=None),
    }


def ratio(a, b):
    return a / b if b else None


def metrics(count):
    c, w, r, f, u = (count[key] for key in 'CWRFU')
    k, named = c + w + r, c + w + f
    return dict(K=k, C=c, W=w, R=r, U=u, F=f, correct=ratio(c, k), wrong=ratio(w, k),
                missed=ratio(r, k), false_name=ratio(f, u), unknown_rejection=ratio(u - f, u),
                precision=ratio(c, named), coverage=ratio(named, k + u))


def opportunity(count, truth, names, weight):
    """Any wrong name takes precedence, including a conflicting second track."""
    if truth > 0:
        key = 'W' if names - {truth} else 'C' if names else 'R'
    else:
        count['U'] += weight
        key = 'F' if names else 'unknown'
    count[key] += weight
    return key


def component_counts(people, groups):
    # Meetings connected even transitively by the same speaker are one cluster.
    by_person = defaultdict(set)
    for meeting, speakers in people.items():
        for person in speakers:
            by_person[person].add(meeting)
    remaining = set(people)
    counts = Counter()
    while remaining:
        pending = [remaining.pop()]
        component = set()
        while pending:
            meeting = pending.pop()
            component |= groups[meeting]
            for person in people[meeting]:
                linked = by_person.pop(person, set()) & remaining
                remaining -= linked
                pending.extend(linked)
        counts.update(component)
    return counts


def sample_requirements(counts):
    # Even in the best case, n independent zero-error draws need 1-.05**(1/n)
    # <= limit. These are necessary sample sizes, never confidence estimates
    # for the observed errors or an assertion that these clusters are independent.
    result = {}
    for key, limit in [('K', .005), ('U', .005), ('named', .01)]:
        minimum = math.ceil(math.log(.05) / math.log1p(-limit))
        result[key] = dict(clusters=counts[key], minimum_if_zero_errors=minimum,
                           insufficient_even_if_zero=counts[key] < minimum)
    return result


def validate(row, previous):
    if not isinstance(row, dict) or row.keys() != {
            'meeting', 'turn', 'start_ms', 'end_ms', 'references', 'tracks'}:
        raise ValueError('invalid aligned row')
    if any(type(row[k]) is not int or row[k] <= 0 for k in ('meeting', 'turn', 'end_ms')):
        raise ValueError('use positive integer identifiers and end times')
    if (type(row['start_ms']) is not int or row['start_ms'] != previous[row['meeting']]
            or row['start_ms'] >= row['end_ms']):
        raise ValueError('timeline must start at zero and be contiguous without duplicate tracks')
    previous[row['meeting']] = row['end_ms']
    refs, tracks = row['references'], row['tracks']
    if (not isinstance(refs, list) or any(type(i) is not int or i == 0 for i in refs)
            or len(set(refs)) != len(refs)):
        raise ValueError('use distinct nonzero reference IDs')
    if not isinstance(tracks, dict) or not tracks or tracks.keys() - {'system', 'microphone'}:
        raise ValueError('expected one or both tracks')
    for result in tracks.values():
        if not isinstance(result, dict) or result.keys() != {'label', 'stage', 'person'}:
            raise ValueError('expected a track decision')
        stage, label, person = result['stage'], result['label'], result['person']
        if stage not in STAGES or any(x is not None and (type(x) is not int or x <= 0)
                                      for x in (label, person)):
            raise ValueError('invalid stage or non-anonymous ID')
        if ((person is not None) != (stage in ('hidden', 'visible'))
                or (label is None) != (stage in ('no_capture', 'no_label'))):
            raise ValueError('inconsistent track decision')


def score(rows):
    if not isinstance(rows, list) or not rows:
        raise ValueError('expected a nonempty timeline')
    previous, before, after, turns = Counter(), Counter(), Counter(), Counter()
    stages, hidden, excluded = Counter(), Counter(), Counter()
    people, groups = defaultdict(set), defaultdict(set)
    labels = defaultdict(Counter)
    turn_names, turn_truth, per_person = defaultdict(set), {}, defaultdict(Counter)
    for row in rows:
        validate(row, previous)
        meeting, refs = row['meeting'], row['references']
        ms = row['end_ms'] - row['start_ms']
        tracks = row['tracks']
        people[meeting].update(refs)
        matched, named = set(), set()
        for track, obs in tracks.items():
            stages[obs['stage']] += ms
            if obs['person'] is not None:
                matched.add(obs['person'])
            if obs['stage'] == 'visible':
                named.add(obs['person'])
            if len(refs) == 1 and obs['label'] is not None:
                labels[meeting, track, obs['label']][refs[0]] += ms
        if len(refs) != 1:
            reason = 'silence' if not refs else 'overlap'
            excluded[reason] += ms
            if named:
                excluded[reason + '_named'] += ms
            continue
        truth = refs[0]
        key = meeting, row['turn']
        if turn_truth.setdefault(key, truth) != truth:
            raise ValueError('a single reference turn cannot change speaker')
        turn_names[key].update(named)
        groups[meeting].add('K' if truth > 0 else 'U')
        if named:
            groups[meeting].add('named')
        if len(tracks) == 2:
            excluded['dual_track_single_speaker'] += ms
        if len(named) > 1:
            excluded['conflicting_names'] += ms
        old = opportunity(before, truth, matched, ms)
        new = opportunity(after, truth, named, ms)
        if old != new:
            hidden[old + '_to_' + new] += ms
        if truth > 0:
            per_person[truth][new] += ms
    for key, truth in turn_truth.items():
        opportunity(turns, truth, turn_names[key], 1)
    purity = ratio(sum(max(c.values()) for c in labels.values()),
                   sum(sum(c.values()) for c in labels.values()))
    return dict(acceptance='unverified', before_ms=metrics(before), visible_ms=metrics(after),
                visible_turns=metrics(turns), changed_by_projection_ms=hidden,
                known_macro_correct=ratio(sum(metrics(c)['correct'] for c in per_person.values()),
                                          len(per_person)),
                stage_track_ms=stages, other_ms=excluded,
                label_purity_single_speaker_per_track=purity,
                sample_requirements=sample_requirements(component_counts(people, groups)))


def demo():
    """Hand-authored counterexamples with no acoustic model or measured decisions."""
    rows = []

    def add(ms, refs, stage, person=None, duplicate=False, label=1):
        start = rows[-1]['end_ms'] if rows else 0
        observation = dict(label=label, stage=stage, person=person)
        tracks = dict(microphone=observation)
        if duplicate:
            tracks['system'] = observation.copy()
        rows.append(dict(meeting=1, turn=len(rows)+1, start_ms=start, end_ms=start + ms,
                         references=refs, tracks=tracks))

    add(3000, [1], 'visible', 1, duplicate=True)
    add(3000, [1], 'hidden', 1)
    add(3000, [-1], 'hidden', 1)
    add(3000, [2], 'visible', 1)
    add(3000, [-2], 'visible', 2)
    add(3000, [-1], 'rejected', label=2)
    add(1000, [1], 'short')
    add(16000, [2], 'long')
    add(3000, [2], 'unusable')
    add(3000, [2], 'no_label', label=None)
    add(3000, [2], 'no_capture', label=None)
    add(3000, [1, 2], 'visible', 1)
    add(3000, [], 'visible', 1)
    return rows


def synthetic_report():
    # Explicit baseline comparison is local only. CI can exercise the candidate
    # independently in a shallow clone, with no implicit network fetch.
    baseline = subprocess.check_output(
        ['git', '--no-lazy-fetch', 'show', f'{BASE}:{SOURCE}'], cwd=ROOT, encoding='utf-8')
    original = cases(baseline)
    working = cases((ROOT / SOURCE).read_text(encoding='utf-8'))
    return dict(synthetic=True, model_run=False, sqlite=sqlite3.sqlite_version,
                baseline_commit=BASE, baseline_sql=original, candidate_sql=working,
                scripted_decisions=score(demo()))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--demo-input', action='store_true', help='emit synthetic aligned rows')
    mode.add_argument('--stdin', action='store_true', help='score aligned JSON on standard input')
    args = parser.parse_args()
    try:
        result = (demo() if args.demo_input else score(json.load(sys.stdin))
                  if args.stdin else synthetic_report())
        print(json.dumps(result, indent=2, sort_keys=True, allow_nan=False))
    except (ValueError, TypeError, sqlite3.Error, subprocess.CalledProcessError):
        parser.error('check aligned input or availability of the pinned local SQL sources')
