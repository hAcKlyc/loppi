//! Detail windows use one short reader snapshot. Locate inexpensive IDs first,
//! then materialize text, corrections and speaker revisions only for this page.
use super::*;
use loppi_protocol::detail::{Cursor, Hit, Key, Query, Scope, Target, Window};

#[derive(Clone, Copy)]
struct Span {
    key: Key,
    end: i64,
    source: AudioSource,
}

struct View<'a> {
    db: &'a Connection,
    item: &'a TimelineItem,
    earliest: i64,
    intersects_from: i64,
}

impl<'a> View<'a> {
    fn new(db: &'a Connection, item: &'a TimelineItem) -> Result<Self, String> {
        // Bound backwards seeks, including the no-hit case. Old rows have no
        // maximum length, so consult the sparse long-interval indexes as well.
        let earliest = db.query_row(&format!(
            "SELECT min(t) FROM (SELECT ?1-{CALENDAR_SHORT_INTERVAL_MS} t
              UNION ALL SELECT min(started_ms) FROM coarse_segments
                WHERE ended_ms-started_ms>{CALENDAR_SHORT_INTERVAL_MS} AND started_ms<?1 AND ended_ms>?1
              UNION ALL SELECT min(started_ms) FROM precise_segments
                WHERE ended_ms-started_ms>{CALENDAR_SHORT_INTERVAL_MS} AND started_ms<?1 AND ended_ms>?1)"),
            [item.started_ms], |r| r.get(0)).map_err(|e|e.to_string())?;
        Ok(Self {
            db,
            item,
            earliest,
            intersects_from: item.started_ms,
        })
    }

    // The only interpolated SQL comes from static predicates below. No text
    // leaves SQLite until the visible interval and current membership are known.
    fn rows(
        &self,
        precise: bool,
        predicate: &str,
        at: Key,
        descending: bool,
        count: i64,
    ) -> Result<Vec<Span>, String> {
        let item = self.item;
        let mask = source_mask(item.sources);
        let id = item.id.or(item.manual_range_id).map(|id| id.to_string());
        let relation = if !precise {
            "coarse_segments p INDEXED BY coarse_detail_order WHERE 1"
        } else if item.id.is_some() {
            "precise_segments p INDEXED BY precise_detail_order WHERE EXISTS(
               SELECT 1 FROM transcript_tasks t WHERE t.id=p.task_id AND t.target_kind='event'
               AND t.target_id=?4 AND t.target_version=?5 AND t.state='complete'
               AND p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms)"
        } else {
            "precise_segments p INDEXED BY precise_detail_order WHERE EXISTS(
               SELECT 1 FROM transcript_tasks t JOIN manual_ranges m ON m.id=t.target_id
               WHERE t.id=p.task_id AND t.target_kind='range' AND t.state='complete'
               AND t.target_version=cast(m.revision AS TEXT) AND (?4 IS NULL OR m.id=?4)
               AND p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms)"
        };
        let body = if precise { PRECISE_BODY } else { "p.text" };
        let order = if descending { "DESC" } else { "ASC" };
        let sql=format!("SELECT p.started_ms,p.id,p.ended_ms,p.source FROM {relation}
            AND p.started_ms>=?6 AND p.started_ms<?2 AND p.ended_ms>?1
            AND p.source IN(CASE WHEN ?3&1!=0 THEN 'microphone' END, CASE WHEN ?3&2!=0 THEN 'system' END)
            AND trim({body},{TEXT_WHITESPACE})!=''
            AND {predicate} ORDER BY p.started_ms {order},p.id {order} LIMIT ?9");
        let mut stmt = self.db.prepare_cached(&sql).map_err(|e| e.to_string())?;
        stmt.query_map(
            params![
                self.intersects_from,
                item.ended_ms,
                mask,
                id,
                asr_version(mask, item.started_ms, item.ended_ms),
                self.earliest,
                at.started_ms,
                at.id.to_string(),
                count
            ],
            |row| {
                Ok(Span {
                    key: Key {
                        started_ms: row.get(0)?,
                        id: Uuid::parse_str(&row.get::<_, String>(1)?)
                            .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    },
                    end: row.get(2)?,
                    source: if row.get::<_, String>(3)? == "system" {
                        AudioSource::System
                    } else {
                        AudioSource::Microphone
                    },
                })
            },
        )
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
    }

    fn locate(&self, query: &Query) -> Result<(Key, Target, Option<Uuid>), String> {
        let at = query.at_ms;
        let pivot = Key {
            started_ms: at,
            id: Uuid::nil(),
        };
        let mut missing = false;
        if let Some(Hit {
            kind,
            item_id,
            source,
            started_ms,
            ended_ms,
        }) = &query.hit
        {
            let key = Key {
                started_ms: *started_ms,
                id: *item_id,
            };
            match kind.as_str() {
                "coarse" | "precise" => {
                    let rows = self.rows(
                        kind == "precise",
                        "p.started_ms=?7 AND p.id=?8",
                        key,
                        false,
                        1,
                    )?;
                    if rows.first().is_some_and(|s| {
                        Some(s.source) == *source
                            && s.end == *ended_ms
                            && at < s.end
                            && at >= s.key.started_ms
                    }) {
                        return Ok((key, Target::Matched, Some(*item_id)));
                    }
                    missing = true;
                }
                "mark" | "note" | "ocr" => {
                    let stored = match kind.as_str() {
                        "mark" => "mark",
                        "note" => "comment",
                        _ => "screenshot",
                    };
                    missing=!self.db.query_row("SELECT EXISTS(SELECT 1 FROM moments WHERE id=?1 AND anchor_ms=?2 AND kind=?3)",
                        params![item_id.to_string(),at,stored], |r|r.get::<_,bool>(0)).map_err(|e|e.to_string())?;
                }
                _ => return Err("invalid transcript page".into()),
            }
        }
        // A long overlapping sentence can start an arbitrary number of rows
        // before the first following sentence. Seek it explicitly.
        if !missing {
            for precise in [true, false] {
                if let Some(span) = self
                    .rows(
                        precise,
                        "p.started_ms<=?7 AND p.ended_ms>?7",
                        pivot,
                        true,
                        1,
                    )?
                    .first()
                {
                    return Ok((span.key, Target::Matched, Some(span.key.id)));
                }
            }
        }
        let mask = match query.hit.as_ref().and_then(|h| h.source) {
            Some(AudioSource::Microphone) => 1,
            Some(AudioSource::System) => 2,
            None => source_mask(self.item.sources),
        };
        let cleared = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM clear_ranges WHERE mode='all_data'
            AND source_mask & ?2 != 0 AND from_ms<=?1 AND min(to_ms,committed_ms)>?1)",
                params![at, mask],
                |r| r.get::<_, bool>(0),
            )
            .map_err(|e| e.to_string())?;
        let state = if cleared {
            Target::Cleared
        } else if missing {
            Target::Replaced
        } else if matches!(
            self.item.processing_state.as_str(),
            "pending_asr" | "transcribing" | "settling_asr"
        ) {
            Target::Pending
        } else {
            Target::Gap
        };
        Ok((pivot, state, None))
    }

    // Cursors advance independently but stop before the other stream's first
    // omitted row. Otherwise a sparse stream could reveal a false reading gap.
    fn side(
        &self,
        pivot: Key,
        before: bool,
        inclusive: bool,
        limit: usize,
    ) -> Result<Side, String> {
        let predicate = match (before, inclusive) {
            (true, _) => "(p.started_ms,p.id)<(?7,?8)",
            (false, true) => "(p.started_ms,p.id)>=(?7,?8)",
            (false, false) => "(p.started_ms,p.id)>(?7,?8)",
        };
        let mut coarse = self.rows(false, predicate, pivot, before, limit as i64 + 1)?;
        let mut precise = self.rows(true, predicate, pivot, before, limit as i64 + 1)?;
        let omitted = [coarse.get(limit), precise.get(limit)]
            .into_iter()
            .flatten()
            .map(|s| s.key);
        let edge = if before { omitted.max() } else { omitted.min() };
        let mut more = [false; 2];
        if let Some(edge) = edge {
            for (i, rows) in [&mut coarse, &mut precise].into_iter().enumerate() {
                let keep =
                    rows.partition_point(|s| if before { s.key > edge } else { s.key < edge });
                more[i] = keep < rows.len();
                rows.truncate(keep);
            }
        }
        if before {
            coarse.reverse();
            precise.reverse();
        }
        Ok(Side {
            coarse,
            precise,
            more,
        })
    }

    fn hidden(&self, coarse: &[Span]) -> Result<Vec<Uuid>, String> {
        if coarse.is_empty() {
            return Ok(Vec::new());
        }
        let first = coarse[0].key;
        if self.item.processing_state == "transcribed"
            && !self.rows(true, "1", first, false, 1)?.is_empty()
        {
            return Ok(coarse.iter().map(|s| s.key.id).collect());
        }
        // Inspect timings across page boundaries, never non-visible text.
        let end = coarse.iter().map(|s| s.end).max().unwrap();
        let overlap = Self {
            intersects_from: first.started_ms.max(self.item.started_ms),
            ..*self
        };
        let spans = overlap.rows(
            true,
            "p.started_ms<?7",
            Key {
                started_ms: end,
                id: Uuid::nil(),
            },
            false,
            -1,
        )?;
        Ok(coarse
            .iter()
            .filter(|s| {
                let mut through = s.key.started_ms;
                let mut covered = 0;
                for p in spans
                    .iter()
                    .take_while(|p| p.key.started_ms < s.end)
                    .filter(|p| p.source == s.source)
                {
                    let a = through.max(p.key.started_ms);
                    let b = s.end.min(p.end);
                    covered += (b - a).max(0);
                    through = through.max(b);
                    if covered >= (s.end - s.key.started_ms + 1) / 2 {
                        return true;
                    }
                }
                false
            })
            .map(|s| s.key.id)
            .collect())
    }
}

#[derive(Default)]
struct Side {
    coarse: Vec<Span>,
    precise: Vec<Span>,
    more: [bool; 2],
}

/// Raw audio recycling cannot revoke an edit. All-data cleanup also removes
/// source-independent moments, so check the entire displayed time interval.
pub fn valid(db: &Connection, from: i64, to: i64, generation: i64) -> Result<bool, String> {
    if from < 0 || to <= from || generation < 0 {
        return Err("invalid time range".into());
    }
    db.query_row(
        "SELECT ?1<=(SELECT generation FROM ingestion_state WHERE id=1)
        AND NOT EXISTS(SELECT 1 FROM ingestion_clears g JOIN clear_ranges c ON c.id=g.clear_id
            WHERE g.generation>=?1 AND c.mode='all_data' AND c.from_ms<?3 AND c.to_ms>?2)",
        params![generation, from, to],
        |row| row.get(0),
    )
    .map_err(|e| e.to_string())
}

pub fn window(
    db: &Connection,
    q: &Query,
    generation: i64,
) -> Result<(TimelineItem, Window), String> {
    page(q.limit, 0)?;
    let mut item = match q.scope {
        Scope::Event { event_id } => event_metadata(db, event_id)?,
        Scope::Range {
            started_ms,
            ended_ms,
            sources,
            manual_range_id,
        } => range_metadata_for(db, started_ms, ended_ms, sources, manual_range_id)?,
    };
    if q.at_ms < item.started_ms || q.at_ms >= item.ended_ms {
        return Err("invalid time range".into());
    }
    let view = View::new(db, &item)?;
    let (at, target, matched_id) = view.locate(q)?;
    let binding = |before: bool, coarse: Option<Key>, precise: Option<Key>| {
        let bytes = serde_json::to_vec(&(
            &q.scope,
            q.at_ms,
            &q.hit,
            item.started_ms,
            item.ended_ms,
            item.sources,
            item.revision,
            item.manual_range_id,
            generation,
            before,
            coarse,
            precise,
        ))
        .unwrap();
        format!("{:x}", Sha256::digest(bytes))
    };
    let limit = usize::from(q.limit);
    let (mut left, right) = if let Some(c) = &q.cursor {
        let key = c.coarse.or(c.precise).ok_or("invalid transcript page")?;
        if c.binding != binding(c.before, c.coarse, c.precise) {
            return Err("detail window changed".into());
        }
        let page = view.side(key, c.before, false, limit)?;
        if c.before {
            (page, Side::default())
        } else {
            (Side::default(), page)
        }
    } else {
        let count = limit / 2;
        let right = view.side(at, false, true, limit - count)?;
        // Even limit=1 in a gap after the final sentence must return an
        // addressable row and a backwards continuation.
        let before = if right.coarse.is_empty() && right.precise.is_empty() {
            limit
        } else {
            count
        };
        (view.side(at, true, false, before)?, right)
    };
    // Supply the inverse continuation as well. A bounded GUI buffer can
    // evict a page from either edge and later retrieve it again.
    let prev = if q.cursor.as_ref().is_some_and(|c| !c.before) {
        [true; 2]
    } else {
        left.more
    };
    let next = if q.cursor.as_ref().is_some_and(|c| c.before) {
        [true; 2]
    } else {
        right.more
    };
    left.coarse.extend(right.coarse);
    left.precise.extend(right.precise);
    let keys = left.coarse.iter().chain(&left.precise).map(|s| s.key);
    let first = keys.clone().min();
    let last = keys.max();
    let cursor = |before, more: [bool; 2], edge: Option<Key>| {
        let edge = edge?;
        let coarse = more[0].then_some(edge);
        let precise = more[1].then_some(edge);
        (coarse.is_some() || precise.is_some()).then(|| Cursor {
            binding: binding(before, coarse, precise),
            before,
            coarse,
            precise,
        })
    };
    // The usual 50% same-source rule may suppress a coarse sentence
    // even though the selected instant lies in its uncovered part. Keep
    // that one sentence visible instead of highlighting a nearby speaker.
    let mut hidden_coarse = view.hidden(&left.coarse)?;
    if !q.hit.as_ref().is_some_and(|h| h.kind == "coarse") {
        hidden_coarse.retain(|id| Some(*id) != matched_id);
    }
    let window = Window {
        target,
        matched_id,
        first,
        last,
        before: cursor(true, prev, first),
        after: cursor(false, next, last),
        hidden_coarse,
    };
    if !left.coarse.is_empty() {
        let mut text = db
            .prepare_cached("SELECT text FROM coarse_segments WHERE id=?1")
            .map_err(|e| e.to_string())?;
        for s in left.coarse {
            item.coarse_segments.push(CoarseSegment {
                id: s.key.id,
                source: s.source,
                started_ms: s.key.started_ms,
                ended_ms: s.end,
                text: text
                    .query_row([s.key.id.to_string()], |r| r.get(0))
                    .map_err(|e| e.to_string())?,
            });
        }
    }
    if !left.precise.is_empty() {
        let ids: Vec<_> = left.precise.iter().map(|s| s.key.id).collect();
        let mut stmt = db
            .prepare_cached(&format!(
                "SELECT {PRECISE_FIELDS} FROM precise_segments p
            JOIN precise_identity_projection identity ON identity.segment_id=p.id
            WHERE p.id IN (SELECT value FROM json_each(?1)) ORDER BY p.started_ms,p.id"
            ))
            .map_err(|e| e.to_string())?;
        item.precise_segments = stmt
            .query_map([serde_json::to_string(&ids).unwrap()], read_precise)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        fill_precise_revisions(db, &mut item.precise_segments)?;
    }
    Ok((item, window))
}

#[cfg(test)]
mod tests;
