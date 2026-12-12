//! Entity records (serde shape only; the registry arrives with Task 7).

use crate::ids::{BatchId, EntityId};
use crate::records::Status;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Person,
    Project,
    Item,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EntityOp {
    Create { id: EntityId, kind: EntityKind, name: String },
    Alias { id: EntityId, alias: String },
    Merge { from: EntityId, into: EntityId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityRecord {
    pub batch: BatchId,
    #[serde(flatten)]
    pub op: EntityOp,
    pub status: Status,
    pub at: DateTime<FixedOffset>,
}
