//! On-disk record shapes: facts, corrections, filed lines.

use crate::ids::{BatchId, EntityId, FactId, NoteId};
use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum When {
    Day(NaiveDate),
    Range { from: NaiveDate, to: NaiveDate },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Confirmed,
    Unconfirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Doubt {
    NewEntity,
    AmbiguousEntity,
    RelativeDate,
    Conflict,
    ModelUnsure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemOp {
    Create,
    Assign,
    Status,
    Due,
    LinkProject,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Open,
    InProgress,
    Blocked,
    Done,
    Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionOp {
    Make,
    Reverse,
    Supersede,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeaOp {
    Log,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeaStatus {
    Open,
    Parked,
    Done,
}

/// `Item` and `Idea` name their status `to_status` because `Fact.status`
/// (confirmed/unconfirmed) shares the flattened top level.
/// `Meeting.meeting_kind` avoids the `kind` tag of `Record`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FactBody {
    Item {
        op: ItemOp,
        item: EntityId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<EntityId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_status: Option<ItemStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due: Option<When>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<EntityId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Decision {
        op: DecisionOp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<EntityId>,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<FactId>,
    },
    Shipped {
        what: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<EntityId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        impact: Option<String>,
    },
    Metric {
        name: String,
        value: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    },
    Meeting {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        meeting_kind: Option<String>,
        #[serde(default)]
        attendees: Vec<EntityId>,
    },
    Idea {
        op: IdeaOp,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_status: Option<IdeaStatus>,
    },
    Note {
        #[serde(default)]
        tags: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    pub id: FactId,
    pub note: NoteId,
    pub batch: BatchId,
    #[serde(flatten)]
    pub body: FactBody,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_text: Option<String>,
    pub quote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<EntityId>,
    pub status: Status,
    #[serde(default)]
    pub doubts: Vec<Doubt>,
    pub by: String,
    pub at: DateTime<FixedOffset>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CorrectionOp {
    Retract { fact: FactId },
    Confirm { fact: FactId },
    Replace {
        fact: FactId,
        with: FactBody,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        when: Option<When>,
    },
    MergeEntity { from: EntityId, into: EntityId },
    ConfirmEntity { entity: EntityId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionSource {
    Owner,
    Model { note: NoteId, quote: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    pub id: FactId,
    pub batch: BatchId,
    #[serde(flatten)]
    pub op: CorrectionOp,
    pub source: CorrectionSource,
    pub status: Status,
    pub at: DateTime<FixedOffset>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    Fact(Fact),
    Correction(Correction),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Filed,
    NoFacts,
    Failed { reason: String, attempts: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiledLine {
    pub note: NoteId,
    pub batch: BatchId,
    pub outcome: Outcome,
    pub at: DateTime<FixedOffset>,
}

impl FactBody {
    /// Every entity the body names.
    pub fn entities(&self) -> Vec<EntityId> {
        match self {
            FactBody::Item { item, to, project, .. } => {
                let mut v = vec![item.clone()];
                v.extend(to.iter().cloned());
                v.extend(project.iter().cloned());
                v
            }
            FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => {
                project.iter().cloned().collect()
            }
            FactBody::Meeting { attendees, .. } => attendees.clone(),
            FactBody::Metric { .. } | FactBody::Idea { .. } | FactBody::Note { .. } => Vec::new(),
        }
    }

    /// The `type` tag as written on disk.
    pub fn type_name(&self) -> &'static str {
        match self {
            FactBody::Item { .. } => "item",
            FactBody::Decision { .. } => "decision",
            FactBody::Shipped { .. } => "shipped",
            FactBody::Metric { .. } => "metric",
            FactBody::Meeting { .. } => "meeting",
            FactBody::Idea { .. } => "idea",
            FactBody::Note { .. } => "note",
        }
    }
}
