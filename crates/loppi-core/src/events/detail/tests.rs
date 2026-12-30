use super::*;

fn fixture(range: bool) -> (Connection, Query) {
    let db = crate::Store::new(Connection::open_in_memory().unwrap())
        .unwrap()
        .db;
    let owner = Uuid::from_u128(19);
    let scope = if range {
        db.execute(
            "INSERT INTO manual_ranges VALUES(?1,0,120000,3,1)",
            [owner.to_string()],
        )
        .unwrap();
        Scope::Range {
            manual_range_id: None,
            started_ms: 0,
            ended_ms: 120000,
            sources: EventSources::Both,
        }
    } else {
        db.execute("INSERT INTO named_events(id,started_ms,ended_ms,title,source_mask,revision,origin,boundary_locked,title_locked,asr_required,created_ms) VALUES(?1,0,120000,'fixture',3,1,'manual',1,1,0,0)",[owner.to_string()]).unwrap();
        Scope::Event { event_id: owner }
    };
    let task = Uuid::from_u128(21);
    db.execute("INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,model_id,processor_version,started_ms,ended_ms,source,state,created_ms,updated_ms)
        VALUES(?1,'asr',?2,?3,?4,'fixture','fixture',0,120000,'microphone','complete',0,0)",
        params![task.to_string(),if range {"range"}else{"event"},owner.to_string(),if range {"1"}else{"3:0:120000"}]).unwrap();
    // Deliberately more simultaneous speaker turns than fit on one page.
    for i in 0..80_u128 {
        let start = if i < 50 { 5000_i64 } else { i as i64 * 1000 };
        db.execute(
            "INSERT INTO precise_segments VALUES(?1,?2,'microphone',?3,?4,'project',?2,NULL)",
            params![
                Uuid::from_u128(100 + i).to_string(),
                task.to_string(),
                start,
                start + 500
            ],
        )
        .unwrap();
    }
    for i in 0..13_u128 {
        db.execute(
            "INSERT INTO coarse_segments VALUES(?1,'b','s',?2,?3,?4,'coarse','fixture')",
            params![
                Uuid::from_u128(1000 + i).to_string(),
                if i % 2 == 0 { "system" } else { "microphone" },
                i as i64 * 9000,
                i as i64 * 9000 + 8800
            ],
        )
        .unwrap();
    }
    let hit = Hit {
        kind: "precise".into(),
        item_id: Uuid::from_u128(138),
        source: Some(AudioSource::Microphone),
        started_ms: 5000,
        ended_ms: 5500,
    };
    (
        db,
        Query {
            scope,
            at_ms: 5000,
            hit: Some(hit),
            cursor: None,
            limit: 10,
        },
    )
}

#[test]
fn both_directions_and_ties_match_complete_offset_projection() {
    for range in [false, true] {
        let (db, q) = fixture(range);
        let expected = match q.scope {
            Scope::Event { event_id } => event_detail(&db, event_id, 0, 200).unwrap(),
            Scope::Range {
                manual_range_id: _,
                started_ms,
                ended_ms,
                sources,
            } => range_detail(&db, started_ms, ended_ms, sources, 0, 200).unwrap(),
        };
        let (mut item, first) = window(&db, &q, 0).unwrap();
        assert_eq!(first.matched_id, Some(Uuid::from_u128(138)));
        assert!(
            item.precise_segments
                .iter()
                .any(|s| Some(s.id) == first.matched_id)
        );
        for before in [true, false] {
            let mut query = q.clone();
            query.cursor = if before {
                first.before.clone()
            } else {
                first.after.clone()
            };
            let mut pages = 0;
            while query.cursor.is_some() {
                let (mut next, info) = window(&db, &query, 0).unwrap();
                assert!(next.coarse_segments.len() <= 10 && next.precise_segments.len() <= 10);
                assert!(info.first.is_some() && info.last.is_some());
                pages += 1;
                assert!(pages < 20);
                if before {
                    next.precise_segments.append(&mut item.precise_segments);
                    next.coarse_segments.append(&mut item.coarse_segments);
                    item = next;
                    query.cursor = info.before;
                } else {
                    item.precise_segments.extend(next.precise_segments);
                    item.coarse_segments.extend(next.coarse_segments);
                    query.cursor = info.after;
                }
            }
        }
        assert_eq!(
            serde_json::to_value(item).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
}

#[test]
fn removed_hit_never_becomes_its_simultaneous_neighbor() {
    let (db, mut q) = fixture(false);
    let (_, first) = window(&db, &q, 3).unwrap();
    q.cursor = first.after;
    assert!(window(&db, &q, 4).is_err(), "continuation after cleanup");
    q.at_ms += 1;
    assert!(window(&db, &q, 3).is_err(), "cursor bound to request");
    q.cursor = None;
    let id = q.hit.as_ref().unwrap().item_id;
    db.execute("INSERT INTO text_corrections(id,original_segment_id,current_segment_id,source,started_ms,ended_ms,text,state,revision,created_ms,updated_ms)
        VALUES('c',?1,?1,'microphone',5000,5500,'current','active',1,1,1)",[id.to_string()]).unwrap();
    let (item, updated) = window(&db, &q, 3).unwrap();
    assert_eq!(updated.matched_id, Some(id));
    assert_eq!(
        item.precise_segments
            .iter()
            .find(|s| s.id == id)
            .unwrap()
            .text,
        "current"
    );
    db.execute("DELETE FROM precise_segments WHERE id=?1", [id.to_string()])
        .unwrap();
    let (_, missing) = window(&db, &q, 4).unwrap();
    assert!(matches!(missing.target, Target::Replaced));
    assert_eq!(missing.matched_id, None);
    db.execute(
        "INSERT INTO clear_ranges VALUES('cut',0,12000,1,'all_data',12000)",
        [],
    )
    .unwrap();
    assert!(matches!(
        window(&db, &q, 5).unwrap().1.target,
        Target::Cleared
    ));
    q.limit = 0;
    assert!(window(&db, &q, 5).is_err());
    q.limit = 201;
    assert!(window(&db, &q, 5).is_err());
}

#[test]
fn mixed_precision_uses_union_of_all_same_source_spans_even_outside_page() {
    let (db, mut q) = fixture(true);
    q.hit = None;
    q.at_ms = 500;
    q.limit = 4;
    // Keep a second task pending so this is a mixed, not completed, interval.
    db.execute("INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,model_id,processor_version,started_ms,ended_ms,source,state,created_ms,updated_ms)
        VALUES(?1,'asr','range',?2,'1','fixture','fixture',0,120000,'system','pending',0,0)",
        params![Uuid::from_u128(400).to_string(),Uuid::from_u128(19).to_string()]).unwrap();
    for (id, source, duration) in [
        (700, "microphone", 1000),
        (701, "microphone", 1001),
        (702, "system", 1000),
    ] {
        db.execute(
            "INSERT INTO coarse_segments VALUES(?1,'b','s',?2,5000,?3,'test','fixture')",
            params![Uuid::from_u128(id).to_string(), source, 5000 + duration],
        )
        .unwrap();
    }
    q.at_ms = 5000;
    q.hit = Some(Hit {
        kind: "coarse".into(),
        item_id: Uuid::from_u128(700),
        source: Some(AudioSource::Microphone),
        started_ms: 5000,
        ended_ms: 6000,
    });
    let (item, w) = window(&db, &q, 0).unwrap();
    assert!(item.precise_segments.len() < 50);
    assert!(w.hidden_coarse.contains(&Uuid::from_u128(700)));
    assert!(!w.hidden_coarse.contains(&Uuid::from_u128(701)));
    assert!(!w.hidden_coarse.contains(&Uuid::from_u128(702)));
    q.hit = None;
    q.scope = Scope::Range {
        manual_range_id: None,
        started_ms: 0,
        ended_ms: 120000,
        sources: EventSources::System,
    };
    let (item, _) = window(&db, &q, 0).unwrap();
    assert!(item.precise_segments.is_empty());
    assert!(
        item.coarse_segments
            .iter()
            .all(|s| s.source == AudioSource::System)
    );
}

#[test]
fn long_sentence_overlaps_late_anchor_and_clipped_range() {
    let db = crate::Store::new(Connection::open_in_memory().unwrap())
        .unwrap()
        .db;
    let long = Uuid::from_u128(5);
    let midnight = 86_400_000;
    db.execute(
        "INSERT INTO coarse_segments VALUES(?1,'b','s','system',1,?2,'crossing','fixture')",
        params![long.to_string(), midnight + 2000],
    )
    .unwrap();
    for i in 0..90 {
        db.execute(
            "INSERT INTO coarse_segments VALUES(?1,'b','s','system',?2,?2+50,'ended','fixture')",
            params![
                Uuid::from_u128(100 + i).to_string(),
                midnight - 100000 + i as i64 * 1000
            ],
        )
        .unwrap();
    }
    let mut q = Query {
        scope: Scope::Range {
            manual_range_id: None,
            started_ms: midnight - 110000,
            ended_ms: midnight + 5000,
            sources: EventSources::System,
        },
        at_ms: midnight,
        hit: None,
        cursor: None,
        limit: 10,
    };
    let (item, w) = window(&db, &q, 0).unwrap();
    assert_eq!(w.matched_id, Some(long));
    assert_eq!(item.coarse_segments[0].id, long);
    q.at_ms += 2000;
    assert!(matches!(window(&db, &q, 0).unwrap().1.target, Target::Gap));
}

#[test]
fn partial_coverage_keeps_the_actual_sentence_for_time_and_mark() {
    let (db, mut q) = fixture(true);
    db.execute("DELETE FROM precise_segments", []).unwrap();
    db.execute("DELETE FROM coarse_segments", []).unwrap();
    let coarse = Uuid::from_u128(901);
    let refined = Uuid::from_u128(902);
    let mark = Uuid::from_u128(903);
    db.execute(
        "INSERT INTO coarse_segments VALUES(?1,'b','s','microphone',0,10000,'original','fixture')",
        [coarse.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO precise_segments VALUES(?1,?2,'microphone',0,6000,'partial',?2,NULL)",
        params![refined.to_string(), Uuid::from_u128(21).to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO moments(id,kind,anchor_ms,created_ms) VALUES(?1,'mark',8000,8000)",
        [mark.to_string()],
    )
    .unwrap();
    q.at_ms = 8000;
    for hit in [
        None,
        Some(Hit {
            kind: "mark".into(),
            item_id: mark,
            source: None,
            started_ms: 8000,
            ended_ms: 8001,
        }),
    ] {
        q.hit = hit;
        let (item, w) = window(&db, &q, 0).unwrap();
        assert!(matches!(w.target, Target::Matched));
        assert_eq!(w.matched_id, Some(coarse));
        assert!(!w.hidden_coarse.contains(&coarse));
        assert!(item.coarse_segments.iter().any(|s| s.id == coarse));
    }
    q.hit = None;
    q.at_ms = 3000;
    let (_, w) = window(&db, &q, 0).unwrap();
    assert_eq!(w.matched_id, Some(refined));
    assert!(w.hidden_coarse.contains(&coarse));
    // A simultaneous other source never steals an explicit hit.
    let other = Uuid::from_u128(904);
    db.execute(
        "INSERT INTO coarse_segments VALUES(?1,'b','s','system',0,10000,'other','fixture')",
        [other.to_string()],
    )
    .unwrap();
    q.at_ms = 8000;
    q.hit = Some(Hit {
        kind: "coarse".into(),
        item_id: coarse,
        source: Some(AudioSource::Microphone),
        started_ms: 0,
        ended_ms: 10000,
    });
    assert_eq!(window(&db, &q, 0).unwrap().1.matched_id, Some(coarse));
}

#[test]
fn precise_search_retains_each_manual_owner_under_a_named_event() {
    let (db, mut q) = fixture(true);
    db.execute("INSERT INTO named_events(id,started_ms,ended_ms,title,source_mask,revision,origin,boundary_locked,title_locked,asr_required,created_ms) VALUES(?1,0,150000,'event',3,1,'manual',1,1,0,0)",[Uuid::from_u128(778).to_string()]).unwrap();
    let later = Uuid::from_u128(779);
    let later_task = Uuid::from_u128(780);
    let later_segment = Uuid::from_u128(781);
    db.execute(
        "INSERT INTO manual_ranges VALUES(?1,0,140000,3,1)",
        [later.to_string()],
    )
    .unwrap();
    db.execute("INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,model_id,processor_version,started_ms,ended_ms,source,state,created_ms,updated_ms)
        VALUES(?1,'asr','range',?2,'1','fixture','fixture',0,140000,'microphone','complete',0,0)",
        params![later_task.to_string(),later.to_string()]).unwrap();
    db.execute(
        "INSERT INTO precise_segments VALUES(?1,?2,'microphone',5000,5500,'project later',?2,NULL)",
        params![later_segment.to_string(), later_task.to_string()],
    )
    .unwrap();
    let hits = crate::knowledge::search(&db, Some("project"), 0, 10000, None, 0, 30).unwrap();
    assert_eq!(hits.len(), 2);
    let mut owners = Vec::new();
    for hit in hits {
        let owner = hit.owner.expect("precise search owner");
        let id = owner.manual_range_id.unwrap();
        assert_eq!(owner.id, None);
        q.scope = Scope::Range {
            manual_range_id: Some(id),
            started_ms: owner.started_ms,
            ended_ms: owner.ended_ms,
            sources: owner.sources,
        };
        q.at_ms = hit.started_ms;
        q.hit = Some(Hit {
            kind: hit.kind,
            item_id: hit.item_id,
            source: hit.source,
            started_ms: hit.started_ms,
            ended_ms: hit.ended_ms,
        });
        let (item, w) = window(&db, &q, 0).unwrap();
        assert_eq!(item.manual_range_id, Some(id));
        assert_eq!(w.matched_id, Some(hit.item_id));
        assert!(item.precise_segments.iter().any(|s| s.id == hit.item_id));
        owners.push(id);
    }
    assert!(owners.contains(&later) && owners.contains(&Uuid::from_u128(19)));
}

#[test]
fn cleanup_invalidates_only_overlapping_content_not_audio_recycling() {
    let (db, _) = fixture(false);
    db.execute_batch(
        "INSERT INTO clear_ranges VALUES('raw',0,9000,1,'raw_audio',13000);
        INSERT INTO clear_ranges VALUES('earlier',0,5000,3,'all_data',13000);
        INSERT INTO clear_ranges VALUES('later',10000,12000,3,'all_data',13000)",
    )
    .unwrap();
    assert!(valid(&db, 5000, 10000, 0).unwrap());
    db.execute(
        "INSERT INTO clear_ranges VALUES('now',6000,7000,2,'all_data',13000)",
        [],
    )
    .unwrap();
    assert!(!valid(&db, 5000, 10000, 0).unwrap());
    assert!(valid(&db, 5000, 10000, 4).unwrap());
    assert!(!valid(&db, 5000, 10000, 5).unwrap());
}

#[test]
fn whitespace_never_consumes_a_window_or_hides_a_transcript() {
    for range in [true, false] {
        let (db, mut q) = fixture(range);
        db.execute("UPDATE precise_segments SET text='　 '", [])
            .unwrap();
        db.execute(
            "UPDATE coarse_segments SET text=char(9,10) WHERE started_ms=0",
            [],
        )
        .unwrap();
        q.hit = None;
        q.at_ms = 9000;
        let (item, window) = window(&db, &q, 0).unwrap();
        assert_eq!(item.processing_state, "no_transcript");
        assert!(item.precise_segments.is_empty());
        assert!(!item.coarse_segments.is_empty());
        assert!(item.coarse_segments.iter().all(|row| row.text == "coarse"));
        assert!(window.hidden_coarse.is_empty());
    }
}

#[test]
fn progress_uses_readable_precise_text_on_each_track_and_after_correction() {
    for range in [true, false] {
        let (mut db, mut q) = fixture(range);
        q.limit = 200;
        q.hit = None;
        let task = Uuid::new_v4();
        let blank = Uuid::new_v4();
        db.execute("INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,model_id,processor_version,started_ms,ended_ms,source,state,created_ms,updated_ms)
            SELECT ?1,provider,target_kind,target_id,target_version,model_id,processor_version,started_ms,ended_ms,'system',state,0,0
            FROM cloud_tasks WHERE id=?2",params![task.to_string(),Uuid::from_u128(21).to_string()]).unwrap();
        db.execute(
            "INSERT INTO precise_segments VALUES(?1,?2,'system',0,8800,'　\n',?2,NULL)",
            params![blank.to_string(), task.to_string()],
        )
        .unwrap();
        let (partial, frame) = window(&db, &q, 0).unwrap();
        assert_eq!(partial.processing_state, "partial_transcript");
        assert_eq!(partial.transcription.unwrap().empty, 1);
        assert!(!frame.hidden_coarse.contains(&Uuid::from_u128(1000)));
        assert!(
            partial
                .coarse_segments
                .iter()
                .any(|s| s.id == Uuid::from_u128(1000))
        );
        let tx = db.transaction().unwrap();
        crate::knowledge::correct_text(&tx, blank, "经核对的系统声音", 100).unwrap();
        tx.commit().unwrap();
        let (complete, _) = window(&db, &q, 0).unwrap();
        assert_eq!(complete.processing_state, "transcribed");
        assert_eq!(complete.transcription.unwrap().empty, 0);
        assert!(
            complete
                .precise_segments
                .iter()
                .any(|s| s.id == blank && s.corrected)
        );
    }
}
