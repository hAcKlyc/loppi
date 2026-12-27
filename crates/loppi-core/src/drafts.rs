//! Draft text never enters this reader. Reuse the ingestion tombstones so an
//! external all-data cleanup supersedes a GUI draft, including delayed saves.
use crate::ingestion::cleanup_generation;
use loppi_protocol::{DraftClear, EventSources};
use rusqlite::{Connection, params};

const PAGE: usize = 128;

fn current(db: &Connection, generation: i64) -> Result<i64, String> {
    let now = cleanup_generation(db)?;
    if !(0..=now).contains(&generation) {
        return Err("cleanup generation unavailable".into());
    }
    Ok(now)
}

pub fn clears(db: &Connection, generation: i64) -> Result<(i64, Vec<DraftClear>), String> {
    let now = current(db, generation)?;
    if generation == now {
        return Ok((now, vec![]));
    }
    // The insertion trigger stamps each range with the pre-increment clock.
    let mut statement = db
        .prepare(
            "SELECT g.generation,c.from_ms,c.to_ms,c.source_mask
      FROM ingestion_clears g JOIN clear_ranges c ON c.id=g.clear_id
      WHERE g.generation>=?1 AND c.mode='all_data' ORDER BY g.generation LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let ranges = statement
        .query_map(params![generation, PAGE as i64], |r| {
            Ok(DraftClear {
                generation: r.get(0)?,
                from_ms: r.get(1)?,
                to_ms: r.get(2)?,
                sources: match r.get::<_, i64>(3)? {
                    1 => EventSources::Microphone,
                    2 => EventSources::System,
                    _ => EventSources::Both,
                },
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let next = if ranges.len() == PAGE {
        ranges[PAGE - 1].generation + 1
    } else {
        now
    };
    Ok((next, ranges))
}

pub fn validate_note(db: &Connection, generation: i64, anchor: i64) -> Result<(), String> {
    if generation == current(db, generation)? {
        return Ok(());
    }
    let removed: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM ingestion_clears g
        JOIN clear_ranges c ON c.id=g.clear_id
        WHERE g.generation>=?1 AND c.mode='all_data' AND c.from_ms<=?2 AND c.to_ms>?2)",
            params![generation, anchor],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if removed {
        return Err("此时刻的数据已清理".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_only_invalidates_older_drafts_inside_deleted_intervals() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE ingestion_state(id,generation); INSERT INTO ingestion_state VALUES(1,2);
        CREATE TABLE ingestion_clears(clear_id,generation); INSERT INTO ingestion_clears VALUES('a',0),('b',1);
        CREATE TABLE clear_ranges(id,from_ms,to_ms,mode,source_mask);
        INSERT INTO clear_ranges VALUES('a',1,100,'raw_audio',3),('b',10,20,'all_data',2);").unwrap();
        let (next, ranges) = clears(&db, 0).unwrap();
        assert_eq!((next, ranges.len(), ranges[0].generation), (2, 1, 1));
        assert!(matches!(ranges[0].sources, EventSources::System));
        assert!(validate_note(&db, 0, 9).is_ok());
        assert!(validate_note(&db, 1, 10).is_err());
        assert!(validate_note(&db, 1, 20).is_ok());
        assert!(validate_note(&db, 2, 10).is_ok());
        assert!(validate_note(&db, 3, 10).is_err());
    }
}
