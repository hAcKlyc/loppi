use crate::{AudioSource, workflow::Label};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupImpact {
    pub created_ms: i64,
    pub has_content: bool,
    pub coarse_jobs: u64,
    pub cloud_jobs: u64,
    pub corrections: u64,
    pub speaker_bindings: u64,
    pub people: Vec<CleanupPerson>,
    pub notes: u64,
    pub events: Vec<CleanupEvent>,
    pub runs: Vec<CleanupRun>,
    pub boundaries: Vec<CleanupBoundary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupEvent {
    pub id: String,
    pub title: String,
    pub removed: bool,
    pub summary_invalidated: bool,
    pub adjacent: bool,
    pub labels: Vec<Label>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupRun {
    pub id: String,
    pub event_id: String,
    pub title: String,
    pub name: String,
    pub completed: bool,
    pub started_ms: i64,
    pub ended_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupBoundary {
    pub id: String,
    pub source: AudioSource,
    pub started_ms: i64,
    pub ended_ms: i64,
    pub precise: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupPerson {
    pub id: String,
    pub name: String,
    pub removed: bool,
    pub outside_bindings: u64,
    pub outside_history: u64,
}
