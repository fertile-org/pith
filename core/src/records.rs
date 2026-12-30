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
    Plan,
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
        to_status: Option<ItemStatus>,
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
    MergeWork { primary: FactId, secondary: FactId },
    MergeEntity { from: EntityId, into: EntityId },
    ConfirmEntity { entity: EntityId },
    /// Remove an entity: it no longer exists in the registry.
    RetractEntity { entity: EntityId },
    /// Remove one alias from an entity. Older readers still apply the retraction
    /// and ignore the optional exclusion flag.
    RetractAlias {
        entity: EntityId,
        alias: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        exclude: bool,
    },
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
    /// Doubts an owner Confirm or Replace settles; None means all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolves: Option<Vec<Doubt>>,
    pub at: DateTime<FixedOffset>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    Fact(Fact),
    Correction(Correction),
}

impl Record {
    /// Ordinary equality erases the UTC offset and the sign of zero.
    pub(crate) fn same_source(&self, other: &Self) -> bool {
        let details = |r: &Record| match r {
            Record::Fact(f) => (*f.at.offset(), f.body.metric_bits()),
            Record::Correction(c) => (*c.at.offset(), match &c.op {
                CorrectionOp::Replace { with, .. } => with.metric_bits(),
                _ => None,
            }),
        };
        self == other && details(self) == details(other)
    }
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
    pub(crate) fn metric_bits(&self) -> Option<u64> {
        match self {
            Self::Metric { value, .. } => Some(value.to_bits()),
            _ => None,
        }
    }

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

/// The corrections that take effect, oldest first. An owner Retract or Confirm
/// whose target is another correction's id is applied to that correction:
/// Retract voids it, Confirm makes its effect Confirmed. Later ones win, so a
/// retracted retraction does nothing. Only owner corrections can target
/// corrections; the targeting ones are consumed here and not returned.
pub fn effective_corrections(all: &[Correction]) -> Vec<Correction> {
    resolve_corrections(all, false)
}

/// Changes also needs active corrections that target other corrections, so
/// that reversing an undo remains available in the history.
pub(crate) fn resolve_corrections(all: &[Correction], include_targeting: bool) -> Vec<Correction> {
    let mut sorted: Vec<&Correction> = all.iter().collect();
    sorted.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    let ids: std::collections::HashSet<&FactId> = sorted.iter().map(|c| &c.id).collect();
    let target = |c: &Correction| match &c.op {
        CorrectionOp::Retract { fact } | CorrectionOp::Confirm { fact }
            if c.source == CorrectionSource::Owner && ids.contains(fact) =>
        {
            Some(fact.clone())
        }
        _ => None,
    };
    let mut voided: std::collections::HashSet<FactId> = Default::default();
    let mut confirmed: std::collections::HashSet<FactId> = Default::default();
    for c in sorted.iter().rev() {
        if voided.contains(&c.id) {
            continue;
        }
        if let Some(t) = target(c) {
            if matches!(c.op, CorrectionOp::Retract { .. }) {
                voided.insert(t);
            } else {
                confirmed.insert(t);
            }
        }
    }
    sorted
        .into_iter()
        .filter(|c| (include_targeting || target(c).is_none()) && !voided.contains(&c.id))
        .map(|c| {
            let mut c = c.clone();
            if confirmed.contains(&c.id) {
                c.status = Status::Confirmed;
            }
            c
        })
        .collect()
}
