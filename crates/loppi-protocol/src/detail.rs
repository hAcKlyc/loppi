//! Local GUI contract. No reader lease or database handle is kept between windows.
use crate::{AudioSource, EventSources};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Scope {
    Event {
        event_id: Uuid,
    },
    Range {
        #[serde(default)]
        manual_range_id: Option<Uuid>,
        started_ms: i64,
        ended_ms: i64,
        sources: EventSources,
    },
}

/// Precise search hits retain the owner that actually produced this segment.
/// Other events and newer manual runs may overlap it on the day timeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Owner {
    pub id: Option<Uuid>,
    pub manual_range_id: Option<Uuid>,
    pub started_ms: i64,
    pub ended_ms: i64,
    pub sources: EventSources,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    pub kind: String,
    pub item_id: Uuid,
    pub source: Option<AudioSource>,
    pub started_ms: i64,
    pub ended_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Key {
    pub started_ms: i64,
    pub id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cursor {
    pub binding: String,
    pub before: bool,
    /// Each stream is exclusive. None means exhausted in that direction.
    pub coarse: Option<Key>,
    pub precise: Option<Key>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Query {
    pub scope: Scope,
    pub at_ms: i64,
    pub hit: Option<Hit>,
    pub cursor: Option<Cursor>,
    pub limit: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Matched,
    Replaced,
    Cleared,
    Pending,
    Gap,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Window {
    pub target: Target,
    pub matched_id: Option<Uuid>,
    pub first: Option<Key>,
    pub last: Option<Key>,
    pub before: Option<Cursor>,
    pub after: Option<Cursor>,
    /// Coverage is evaluated across the full scope, including unseen sentences.
    pub hidden_coarse: Vec<Uuid>,
}
