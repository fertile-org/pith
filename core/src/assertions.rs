//! Versioned records for sourced memory claims and owner decisions.

use crate::ids::{AssertionId, BatchId, EntityId, FactId, NoteId};
use crate::records::{Status, When};
use anyhow::{ensure, Result};
use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssertionOrigin {
    Owner,
    Extraction,
    Inference,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssertionSource {
    pub note: NoteId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact: Option<FactId>,
    pub quote: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventRole {
    Observed,
    Planned,
    Due,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventBasis {
    Explicit,
    Relative,
    CaptureInferred,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionAction {
    Confirm,
    Reject,
    Dismiss,
    Forget,
    Edit,
    Reverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    PartOf,
    RelatedTo,
    DependsOn,
    BlockedBy,
}

impl EdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PartOf => "part_of",
            Self::RelatedTo => "related_to",
            Self::DependsOn => "depends_on",
            Self::BlockedBy => "blocked_by",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeExclusion {
    pub project: EntityId,
    pub kind: EdgeKind,
    pub from: EntityId,
    pub to: EntityId,
}

/// Keep the original edge wire shape; other claims have an exact, typed key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MemoryExclusion {
    Edge(ScopeExclusion),
    Belief(BeliefExclusion),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeliefExclusion {
    pub project: Option<EntityId>,
    pub belief: BeliefKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BeliefKey {
    Alias { subject: EntityId, value: String },
    Subtype { subject: EntityId, value: String },
    Preference { subject: EntityId, value: String },
    Relationship { edge: EdgeKind, from: EntityId, to: Option<EntityId>, reason: Option<String> },
    Supersedes { from: AssertionId, to: AssertionId },
}

impl MemoryExclusion {
    fn valid(&self) -> bool {
        match self {
            Self::Edge(scope) => is_project(&scope.project) && is_entity(&scope.from) && is_entity(&scope.to),
            Self::Belief(scope) => scope.project.as_ref().is_none_or(is_project) && match &scope.belief {
                BeliefKey::Alias { subject, value } | BeliefKey::Subtype { subject, value }
                | BeliefKey::Preference { subject, value } => is_entity(subject) && !value.trim().is_empty(),
                BeliefKey::Relationship { edge, from, to, reason } => is_entity(from)
                    && (to.as_ref().is_some_and(is_entity) || (*edge == EdgeKind::BlockedBy
                        && to.is_none() && reason.as_ref().is_some_and(|s| !s.trim().is_empty()))),
                BeliefKey::Supersedes { from, to } => is_assertion_id(from) && is_assertion_id(to),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssertionBody {
    PartOf {
        from: EntityId,
        to: EntityId,
    },
    RelatedTo {
        from: EntityId,
        to: EntityId,
    },
    DependsOn {
        from: EntityId,
        to: EntityId,
    },
    BlockedBy {
        from: EntityId,
        to: Option<EntityId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Supersedes {
        from: AssertionId,
        to: AssertionId,
    },
    Event {
        fact: FactId,
        role: EventRole,
        basis: EventBasis,
        when: Option<When>,
        condition: Option<String>,
        reason: Option<String>,
    },
    Alias {
        subject: EntityId,
        value: String,
    },
    Subtype {
        subject: EntityId,
        value: String,
    },
    Preference {
        subject: EntityId,
        value: String,
    },
    Decision {
        action: DecisionAction,
        targets: Vec<AssertionId>,
        #[serde(default)]
        predecessor_heads: Vec<AssertionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exclusion: Option<MemoryExclusion>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assertion {
    pub v: u32,
    pub id: AssertionId,
    pub device: String,
    pub batch: BatchId,
    pub at: DateTime<FixedOffset>,
    pub origin: AssertionOrigin,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<EntityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_from: Option<NoteId>,
    #[serde(flatten)]
    pub body: AssertionBody,
    pub valid_from: Option<NaiveDate>,
    pub valid_until: Option<NaiveDate>,
    #[serde(default)]
    pub sources: Vec<AssertionSource>,
    #[serde(default)]
    pub depends_on: Vec<AssertionId>,
    #[serde(default)]
    pub replaces: Vec<AssertionId>,
}

impl Assertion {
    /// Multiple quotes or facts from a note still count as one original source.
    pub fn independent_supports(&self) -> BTreeSet<&NoteId> {
        self.sources.iter().map(|source| &source.note).collect()
    }

    pub(crate) fn same_source(&self, other: &Self) -> bool {
        self == other && self.at.offset() == other.at.offset()
    }

    pub(crate) fn validate(&self, device: &str, batch: &BatchId) -> Result<()> {
        use AssertionBody::*;
        ensure!(
            self.v == VERSION,
            "unsupported memory record version {}",
            self.v
        );
        ensure!(
            self.device == device,
            "assertion device does not match its directory"
        );
        ensure!(
            &self.batch == batch && has_prefix(batch.as_str(), "b_"),
            "invalid assertion batch"
        );
        ensure!(is_assertion_id(&self.id), "invalid assertion ID");
        ensure!(
            self.project.as_ref().is_none_or(is_project),
            "invalid assertion project"
        );
        ensure!(
            !matches!((self.valid_from, self.valid_until), (Some(from), Some(to)) if from > to),
            "inverted assertion validity interval"
        );
        ensure!(
            self.depends_on
                .iter()
                .chain(&self.replaces)
                .all(is_assertion_id),
            "invalid assertion reference"
        );
        ensure!(
            self.sources.iter().all(|source| {
                has_prefix(source.note.as_str(), "n_")
                    && source.fact.as_ref().is_none_or(is_fact_id)
                    && !source.quote.trim().is_empty()
            }),
            "invalid assertion source"
        );
        if self.origin == AssertionOrigin::Owner {
            ensure!(
                self.generated_from.is_none(),
                "owner assertion cannot be a filing"
            );
        } else {
            ensure!(
                !self.sources.is_empty(),
                "assertion has no verbatim sources"
            );
            if self.origin == AssertionOrigin::Inference {
                ensure!(
                    self.status == Status::Unconfirmed,
                    "inferences require owner confirmation"
                );
            }
            if let Some(note) = &self.generated_from {
                ensure!(
                    self.sources.iter().any(|s| &s.note == note),
                    "generating note has no source"
                );
            } else {
                ensure!(
                    self.origin != AssertionOrigin::Extraction,
                    "extraction has no generating note"
                );
            }
        }
        let valid_body = match &self.body {
            PartOf { from, to } | RelatedTo { from, to } | DependsOn { from, to } => {
                is_entity(from) && is_entity(to)
            }
            BlockedBy { from, to, reason } => {
                is_entity(from)
                    && match to {
                        Some(to) => is_entity(to),
                        None => reason
                            .as_ref()
                            .is_some_and(|reason| !reason.trim().is_empty()
                                && (self.origin == AssertionOrigin::Owner
                                    || self.sources.iter().any(|source| source.quote.contains(reason)))),
                    }
            }
            Supersedes { from, to } => is_assertion_id(from) && is_assertion_id(to),
            Event { fact, .. } => is_fact_id(fact),
            Alias { subject, value }
            | Subtype { subject, value }
            | Preference { subject, value } => is_entity(subject) && !value.trim().is_empty(),
            Decision {
                action,
                targets,
                predecessor_heads,
                exclusion,
                ..
            } => {
                ensure!(
                    self.origin == AssertionOrigin::Owner && self.status == Status::Confirmed,
                    "decision requires confirmed owner provenance"
                );
                !targets.is_empty()
                    && targets.iter().chain(predecessor_heads).all(is_assertion_id)
                    && exclusion.as_ref().is_none_or(|scope| {
                        matches!(action, DecisionAction::Reject | DecisionAction::Forget) && scope.valid()
                    })
            }
        };
        ensure!(valid_body, "invalid assertion payload");
        Ok(())
    }
}

fn has_prefix(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|suffix| !suffix.trim().is_empty())
}

fn is_assertion_id(id: &AssertionId) -> bool {
    has_prefix(id.as_str(), "a_")
}

fn is_fact_id(id: &FactId) -> bool {
    has_prefix(id.as_str(), "f_")
}

fn is_project(id: &EntityId) -> bool {
    has_prefix(id.as_str(), "project/")
}

fn is_entity(id: &EntityId) -> bool {
    is_project(id) || has_prefix(id.as_str(), "person/") || has_prefix(id.as_str(), "item/")
}

pub(crate) fn same_history(left: &[Assertion], right: &[Assertion]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a.same_source(b))
}

pub(crate) fn eligible(complete: bool, winning_extraction: Option<bool>) -> bool {
    complete && winning_extraction.unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_winning_evidence() {
        assert!(!eligible(false, None));
        assert!(!eligible(true, Some(false)));
        assert!(eligible(true, None));
        assert!(eligible(true, Some(true)));
    }

    #[test]
    fn proposed_edge_wire_contract() {
        let wire = r#"{"v":2,"id":"a_ui","device":"d_a","batch":"b_a","at":"2026-12-22T10:00:00+07:00","origin":"inference","status":"unconfirmed","project":"project/harbor","from":"item/ui","kind":"part_of","to":"item/voucher","valid_from":"2026-12-22","valid_until":null,"sources":[{"note":"n_ui","fact":"f_ui","quote":"Voucher UI"},{"note":"n_update","fact":"f_stop","quote":"voucher feature"}],"depends_on":[],"replaces":[]}"#;
        let assertion: Assertion = serde_json::from_str(wire).unwrap();
        assertion.validate("d_a", &BatchId::new("b_a")).unwrap();
        assert_eq!(
            serde_json::to_value(&assertion).unwrap(),
            serde_json::from_str::<serde_json::Value>(wire).unwrap(),
        );
        assert_eq!(assertion.at.offset().local_minus_utc(), 7 * 60 * 60);
    }

    #[test]
    fn assertion_variants_round_trip() {
        use serde_json::json;

        let source = json!({"note":"n_ui","fact":"f_ui","quote":"Voucher UI"});
        let bodies = [
            json!({"kind":"part_of","from":"item/ui","to":"item/voucher"}),
            json!({"kind":"related_to","from":"item/ui","to":"item/voucher"}),
            json!({"kind":"depends_on","from":"item/ui","to":"item/voucher"}),
            json!({"kind":"blocked_by","from":"item/ui","to":"item/voucher"}),
            json!({"kind":"blocked_by","from":"item/ui","to":null,"reason":"Voucher UI"}),
            json!({"kind":"supersedes","from":"a_new","to":"a_previous"}),
            json!({"kind":"event","fact":"f_ui","role":"planned","basis":"explicit",
                   "when":{"from":"2026-12-22","to":"2026-12-23"},"condition":"unblocked","reason":"Voucher UI"}),
            json!({"kind":"alias","subject":"item/ui","value":"Voucher UI"}),
            json!({"kind":"subtype","subject":"item/ui","value":"task"}),
            json!({"kind":"preference","subject":"project/harbor","value":"Task names in English"}),
            json!({"kind":"decision","action":"reject","targets":["a_ui"],"predecessor_heads":["a_previous"],
                   "exclusion":{"project":"project/harbor","kind":"part_of","from":"item/ui","to":"item/voucher"}}),
            json!({"kind":"decision","action":"forget","targets":["a_ui"],"predecessor_heads":[],
                   "exclusion":{"project":null,"belief":{"kind":"alias","subject":"item/ui","value":"Voucher UI"}}}),
            json!({"kind":"decision","action":"reverse","targets":["a_previous"],"predecessor_heads":["a_previous"]}),
        ];
        for body in bodies {
            let decision = body["kind"] == "decision";
            let mut wire = json!({
                "v": 2, "id": "a_ui", "device": "d_a", "batch": "b_a",
                "at": "2026-12-22T10:00:00+07:00",
                "origin": if decision { "owner" } else { "inference" },
                "status": if decision { "confirmed" } else { "unconfirmed" },
                "project": "project/harbor", "valid_from": null, "valid_until": null,
                "sources": if decision { json!([]) } else { json!([source.clone()]) },
                "depends_on": [], "replaces": []
            });
            wire.as_object_mut()
                .unwrap()
                .extend(body.as_object().unwrap().clone());
            let assertion: Assertion = serde_json::from_value(wire.clone()).unwrap();
            assertion.validate("d_a", &BatchId::new("b_a")).unwrap();
            let actual = serde_json::to_value(&assertion).unwrap();
            assert_eq!(actual, wire);
            assert!(assertion.same_source(&serde_json::from_value(actual).unwrap()));
        }
    }
}
