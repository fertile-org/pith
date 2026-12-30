mod common;

use common::{secs, t0};
use pith_core::{
    assertions::{
        Assertion, AssertionBody, AssertionOrigin, AssertionSource, BeliefExclusion, BeliefKey,
        DecisionAction, EdgeKind, EventBasis, EventRole, MemoryExclusion, ScopeExclusion, VERSION,
    },
    entities::{entity_id, EntityKind, EntityOp, EntityRecord},
    feedback::{self, MemoryFilter},
    ids::{AssertionId, BatchId, EntityId, FactId, NoteId},
    inbox::Note,
    memory::Memory,
    records::*,
    store::Knowledge,
};
use std::collections::{BTreeMap, BTreeSet};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        self.0
    }
    fn usize(&mut self, n: usize) -> usize {
        (self.next() as usize) % n.max(1)
    }
    fn flag(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

#[derive(Default)]
struct Features {
    alias_belief: bool,
    subtype_belief: bool,
    preference_belief: bool,
    belief_exclusion: bool,
    person_speaker: bool,
    project_alias_facts: bool,
    related_to: bool,
    depends_on_edge: bool,
    blocked_by: bool,
    supersedes: bool,
    depends_on_ref: bool,
    replaces_chain: bool,
    concurrent_successors: bool,
    multi_target_decision: bool,
    overlapping_targets: bool,
    twin_assertion: bool,
    twin_exclusion: bool,
    predecessor_heads: bool,
    validity_window: bool,
    unconfirmed_entity: bool,
    confirm_entity: bool,
    retract_entity: bool,
    retract_alias: bool,
    retract_alias_exclude: bool,
    merge_work: bool,
    undo_merge: bool,
    undo_replace: bool,
    replace_moves_item: bool,
    planned: bool,
    named_quotes: bool,
    parent_chain: bool,
    parent_cycle: bool,
    same_timestamp: bool,
    late_batch: bool,
    shuffled: bool,
}

struct History {
    k: Knowledge,
    notes: Vec<Note>,
    tick: i64,
    seq: usize,
    items: Vec<EntityId>,
    projects: Vec<EntityId>,
    people: Vec<EntityId>,
    names: BTreeMap<EntityId, String>,
    facts: Vec<FactId>,
    work_facts: Vec<FactId>,
    links: Vec<AssertionId>,
    beliefs: Vec<AssertionId>,
    decisions: Vec<AssertionId>,
    corrections: Vec<FactId>,
    merges: Vec<FactId>,
    replaces: Vec<FactId>,
    features: Features,
}

impl History {
    fn new() -> Self {
        Self {
            k: Knowledge {
                scoped_identity: true,
                ..Default::default()
            },
            notes: Vec::new(),
            tick: 10,
            seq: 0,
            items: Vec::new(),
            projects: vec![
                entity_id(EntityKind::Project, "Harbor"),
                entity_id(EntityKind::Project, "Meadow"),
                entity_id(EntityKind::Project, "Ops"),
            ],
            people: Vec::new(),
            names: BTreeMap::new(),
            facts: Vec::new(),
            work_facts: Vec::new(),
            links: Vec::new(),
            beliefs: Vec::new(),
            decisions: Vec::new(),
            corrections: Vec::new(),
            merges: Vec::new(),
            replaces: Vec::new(),
            features: Features::default(),
        }
    }

    fn at(&mut self) -> chrono::DateTime<chrono::FixedOffset> {
        self.tick += 1;
        t0() + secs(self.tick)
    }

    fn later_day(&mut self) {
        self.tick += 86_400;
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}_{:04}", self.seq)
    }

    fn name_of(&self, id: &EntityId) -> String {
        self.names
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.as_str().to_string())
    }

    fn push_batch(
        &mut self,
        batch: BatchId,
        at: chrono::DateTime<chrono::FixedOffset>,
        records: Vec<Record>,
        entities: Vec<EntityRecord>,
        assertions: Vec<Assertion>,
        filed: Vec<FiledLine>,
    ) {
        self.k.records.extend(records);
        self.k.entities.extend(entities);
        self.k.assertions.extend(assertions);
        self.k.filed.extend(filed);
        self.k.batch_ends.insert(batch, at);
    }

    fn add_note(&mut self, text: &str, at: chrono::DateTime<chrono::FixedOffset>) -> Note {
        let note = Note {
            id: NoteId::new(format!("n_hist_{:04}", self.seq + 1)),
            device: "d_history".into(),
            captured_at: at,
            text: text.into(),
        };
        self.k.captured.insert(note.id.clone(), at);
        self.notes.push(note.clone());
        note
    }

    fn seed_projects(&mut self) {
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let entities = self
            .projects
            .iter()
            .map(|id| {
                let name = id.as_str().trim_start_matches("project/").replace('-', " ");
                self.names.insert(id.clone(), name.clone());
                EntityRecord {
                    batch: batch.clone(),
                    op: EntityOp::Create {
                        id: id.clone(),
                        kind: EntityKind::Project,
                        name,
                    },
                    status: Status::Confirmed,
                    at,
                }
            })
            .collect();
        self.push_batch(batch, at, vec![], entities, vec![], vec![]);
    }

    fn create_item(&mut self, rng: &mut Rng) {
        self.create_item_capped(rng, 6);
    }

    fn create_item_capped(&mut self, rng: &mut Rng, cap: usize) {
        if self.items.len() >= cap {
            return;
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let project = self.projects[rng.usize(self.projects.len())].clone();
        let title = format!("Item {}", self.seq);
        let item = entity_id(EntityKind::Item, &title);
        self.names.insert(item.clone(), title.clone());
        let note = self.add_note(
            &format!("{}: {title} (open)", self.name_of(&project)),
            at,
        );
        let fact_id = FactId::new(self.next_id("f"));
        self.items.push(item.clone());
        self.facts.push(fact_id.clone());
        self.work_facts.push(fact_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Fact(Fact {
                id: fact_id,
                note: note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Create,
                    item: item.clone(),
                    project: Some(project),
                    to_status: Some(ItemStatus::Open),
                    to: None,
                    due: None,
                    text: None,
                },
                when: Some(When::Day(at.date_naive())),
                when_text: None,
                quote: note.text.clone(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "oracle".into(),
                at,
            })],
            vec![EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Create {
                    id: item,
                    kind: EntityKind::Item,
                    name: title,
                },
                status: Status::Confirmed,
                at,
            }],
            vec![],
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
    }

    fn create_unconfirmed_person(&mut self, rng: &mut Rng) {
        if self.people.len() >= 2 {
            return;
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let name = format!("Person {}", self.seq);
        let person = entity_id(EntityKind::Person, &name);
        self.names.insert(person.clone(), name.clone());
        self.people.push(person.clone());
        self.features.unconfirmed_entity = true;
        let item = if self.items.is_empty() {
            None
        } else {
            Some(self.items[rng.usize(self.items.len())].clone())
        };
        let mut records = vec![];
        let mut filed = vec![];
        if let Some(item) = item {
            let quote = format!("{} said {} is open", name, self.name_of(&item));
            let note = self.add_note(&quote, at);
            let fact_id = FactId::new(self.next_id("f"));
            self.facts.push(fact_id.clone());
            self.features.person_speaker = true;
            records.push(Record::Fact(Fact {
                id: fact_id,
                note: note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Comment,
                    item,
                    project: None,
                    to_status: None,
                    to: None,
                    due: None,
                    text: Some(quote.clone()),
                },
                when: Some(When::Day(at.date_naive())),
                when_text: None,
                quote,
                speaker: Some(person.clone()),
                status: Status::Confirmed,
                doubts: vec![],
                by: "oracle".into(),
                at,
            }));
            filed.push(FiledLine {
                note: note.id,
                batch: batch.clone(),
                outcome: Outcome::Filed,
                at,
            });
        }
        self.push_batch(
            batch.clone(),
            at,
            records,
            vec![
                EntityRecord {
                    batch: batch.clone(),
                    op: EntityOp::Create {
                        id: person.clone(),
                        kind: EntityKind::Person,
                        name,
                    },
                    status: Status::Unconfirmed,
                    at,
                },
                EntityRecord {
                    batch,
                    op: EntityOp::Alias {
                        id: person,
                        alias: format!("nick {}", self.seq),
                    },
                    status: Status::Confirmed,
                    at,
                },
            ],
            vec![],
            filed,
        );
    }

    fn replace_fact(&mut self, rng: &mut Rng, move_item: bool) {
        if self.facts.is_empty() || self.items.is_empty() {
            return self.create_item(rng);
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let fact = self.facts[rng.usize(self.facts.len())].clone();
        let item = if move_item && self.items.len() > 1 {
            self.features.replace_moves_item = true;
            self.items[rng.usize(self.items.len())].clone()
        } else {
            self.items[rng.usize(self.items.len())].clone()
        };
        let project = self.projects[rng.usize(self.projects.len())].clone();
        let correction_id = FactId::new(self.next_id("c"));
        self.corrections.push(correction_id.clone());
        self.replaces.push(correction_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Correction(Correction {
                id: correction_id,
                batch,
                op: CorrectionOp::Replace {
                    fact,
                    with: FactBody::Item {
                        op: ItemOp::Status,
                        item,
                        project: Some(project),
                        to_status: Some(ItemStatus::Blocked),
                        to: None,
                        due: None,
                        text: None,
                    },
                    when: None,
                },
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at,
            })],
            vec![],
            vec![],
            vec![],
        );
    }

    fn retract_fact(&mut self, rng: &mut Rng) {
        if self.facts.is_empty() {
            return self.create_item(rng);
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let fact = self.facts[rng.usize(self.facts.len())].clone();
        let correction_id = FactId::new(self.next_id("c"));
        self.corrections.push(correction_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Correction(Correction {
                id: correction_id,
                batch,
                op: CorrectionOp::Retract { fact },
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at,
            })],
            vec![],
            vec![],
            vec![],
        );
    }

    fn add_alias(&mut self, rng: &mut Rng) {
        if self.items.is_empty() {
            return self.create_item(rng);
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let item = self.items[rng.usize(self.items.len())].clone();
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![EntityRecord {
                batch,
                op: EntityOp::Alias {
                    id: item,
                    alias: format!("alias {}", self.seq),
                },
                status: Status::Confirmed,
                at,
            }],
            vec![],
            vec![],
        );
    }

    fn alias_project_with_facts(&mut self, rng: &mut Rng) {
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let project = self.projects[2].clone();
        self.features.project_alias_facts = true;
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![EntityRecord {
                batch,
                op: EntityOp::Alias {
                    id: project.clone(),
                    alias: format!("ops alias {}", self.seq),
                },
                status: Status::Confirmed,
                at,
            }],
            vec![],
            vec![],
        );
        for _ in 0..3 {
            if self.items.len() >= 6 {
                break;
            }
            self.create_item_on(rng, project.clone());
        }
    }

    fn create_item_on(&mut self, rng: &mut Rng, project: EntityId) {
        if self.items.len() >= 6 {
            return;
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let title = format!("Item {}", self.seq);
        let item = entity_id(EntityKind::Item, &title);
        self.names.insert(item.clone(), title.clone());
        let note = self.add_note(
            &format!("{}: {title} (open)", self.name_of(&project)),
            at,
        );
        let fact_id = FactId::new(self.next_id("f"));
        self.items.push(item.clone());
        self.facts.push(fact_id.clone());
        self.work_facts.push(fact_id.clone());
        let _ = rng;
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Fact(Fact {
                id: fact_id,
                note: note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Create,
                    item: item.clone(),
                    project: Some(project),
                    to_status: Some(ItemStatus::Open),
                    to: None,
                    due: None,
                    text: None,
                },
                when: Some(When::Day(at.date_naive())),
                when_text: None,
                quote: note.text.clone(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "oracle".into(),
                at,
            })],
            vec![EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Create {
                    id: item,
                    kind: EntityKind::Item,
                    name: title,
                },
                status: Status::Confirmed,
                at,
            }],
            vec![],
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
    }

    fn merge_items(&mut self, rng: &mut Rng) {
        if self.items.len() < 2 {
            self.create_item(rng);
            self.create_item(rng);
        }
        if self.items.len() < 2 {
            return;
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let from = self.items[rng.usize(self.items.len())].clone();
        let mut into = self.items[rng.usize(self.items.len())].clone();
        if from == into {
            into = self.items[(rng.usize(self.items.len()) + 1) % self.items.len()].clone();
        }
        if from == into {
            return;
        }
        let correction_id = FactId::new(self.next_id("c"));
        self.corrections.push(correction_id.clone());
        self.merges.push(correction_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Correction(Correction {
                id: correction_id,
                batch,
                op: CorrectionOp::MergeEntity { from, into },
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at,
            })],
            vec![],
            vec![],
            vec![],
        );
    }

    fn merge_entities_op(&mut self, rng: &mut Rng) {
        if self.items.len() < 2 {
            self.create_item(rng);
            self.create_item(rng);
        }
        if self.items.len() < 2 {
            return;
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let from = self.items[rng.usize(self.items.len())].clone();
        let into = self.items[(rng.usize(self.items.len()) + 1) % self.items.len()].clone();
        if from == into {
            return;
        }
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![EntityRecord {
                batch,
                op: EntityOp::Merge { from, into },
                status: Status::Confirmed,
                at,
            }],
            vec![],
            vec![],
        );
    }

    fn move_project(&mut self, rng: &mut Rng) {
        if self.items.is_empty() {
            return self.create_item(rng);
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let item = self.items[rng.usize(self.items.len())].clone();
        let project = self.projects[rng.usize(self.projects.len())].clone();
        let note = self.add_note(
            &format!(
                "Move {} to {}",
                self.name_of(&item),
                self.name_of(&project)
            ),
            at,
        );
        let fact_id = FactId::new(self.next_id("f"));
        self.facts.push(fact_id.clone());
        self.work_facts.push(fact_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Fact(Fact {
                id: fact_id,
                note: note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::LinkProject,
                    item,
                    project: Some(project),
                    to_status: None,
                    to: None,
                    due: None,
                    text: None,
                },
                when: Some(When::Day(at.date_naive())),
                when_text: None,
                quote: note.text.clone(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "oracle".into(),
                at,
            })],
            vec![],
            vec![],
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
    }

    fn add_edge(&mut self, rng: &mut Rng, kind: u8, cycle: bool) {
        if self.items.len() < 2 {
            self.create_item(rng);
            self.create_item(rng);
        }
        if self.items.len() < 2 {
            return;
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let from = self.items[rng.usize(self.items.len())].clone();
        let to = if cycle {
            self.items[0].clone()
        } else {
            self.items[rng.usize(self.items.len())].clone()
        };
        if from == to {
            return;
        }
        let from_name = self.name_of(&from);
        let to_name = self.name_of(&to);
        let (phrase, body) = match kind {
            1 => {
                self.features.related_to = true;
                (
                    format!("{from_name} is related to {to_name}"),
                    AssertionBody::RelatedTo {
                        from: from.clone(),
                        to: to.clone(),
                    },
                )
            }
            2 => {
                self.features.depends_on_edge = true;
                (
                    format!("{from_name} depends on {to_name}"),
                    AssertionBody::DependsOn {
                        from: from.clone(),
                        to: to.clone(),
                    },
                )
            }
            3 => {
                self.features.blocked_by = true;
                (
                    format!("{from_name} is blocked by {to_name}"),
                    AssertionBody::BlockedBy {
                        from: from.clone(),
                        to: Some(to.clone()),
                        reason: None,
                    },
                )
            }
            _ => (
                format!("{from_name} is part of {to_name}"),
                AssertionBody::PartOf {
                    from: from.clone(),
                    to: to.clone(),
                },
            ),
        };
        self.features.named_quotes = true;
        if cycle {
            self.features.parent_cycle = true;
        }
        let note = self.add_note(&phrase, at);
        let fact_id = FactId::new(self.next_id("f"));
        self.facts.push(fact_id.clone());
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.links.push(assertion_id.clone());
        let project = if rng.flag() {
            Some(self.projects[rng.usize(self.projects.len())].clone())
        } else {
            None
        };
        let mut assertions = vec![Assertion {
            v: VERSION,
            id: assertion_id,
            device: "d_history".into(),
            batch: batch.clone(),
            at,
            origin: AssertionOrigin::Inference,
            status: Status::Unconfirmed,
            project: project.clone(),
            generated_from: Some(note.id.clone()),
            body: body.clone(),
            valid_from: None,
            valid_until: None,
            sources: vec![AssertionSource {
                note: note.id.clone(),
                fact: Some(fact_id.clone()),
                quote: note.text.clone(),
            }],
            depends_on: vec![],
            replaces: vec![],
        }];
        if rng.flag() {
            self.features.twin_assertion = true;
            let twin_id = AssertionId::new(self.next_id("a"));
            self.links.push(twin_id.clone());
            assertions.push(Assertion {
                v: VERSION,
                id: twin_id,
                device: "d_history".into(),
                batch: batch.clone(),
                at,
                origin: AssertionOrigin::Inference,
                status: Status::Unconfirmed,
                project,
                generated_from: Some(note.id.clone()),
                body,
                valid_from: None,
                valid_until: None,
                sources: vec![AssertionSource {
                    note: note.id.clone(),
                    fact: Some(fact_id.clone()),
                    quote: note.text.clone(),
                }],
                depends_on: vec![],
                replaces: vec![],
            });
        }
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Fact(Fact {
                id: fact_id.clone(),
                note: note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Comment,
                    item: from.clone(),
                    project: None,
                    to_status: None,
                    to: None,
                    due: None,
                    text: Some(note.text.clone()),
                },
                when: Some(When::Day(at.date_naive())),
                when_text: None,
                quote: note.text.clone(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "oracle".into(),
                at,
            })],
            vec![],
            assertions,
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
    }

    fn add_belief(&mut self, rng: &mut Rng, kind: u8, scoped: bool) {
        let subject = if !self.people.is_empty() && rng.flag() {
            self.people[rng.usize(self.people.len())].clone()
        } else if !self.items.is_empty() {
            self.items[rng.usize(self.items.len())].clone()
        } else {
            return self.create_item(rng);
        };
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let value = match kind {
            1 => {
                self.features.subtype_belief = true;
                format!("kind {}", self.seq)
            }
            2 => {
                self.features.preference_belief = true;
                format!("prefers {}", self.seq)
            }
            _ => {
                self.features.alias_belief = true;
                format!("aka {}", self.seq)
            }
        };
        let subject_name = self.name_of(&subject);
        let quote = format!("{subject_name} {value}");
        self.features.named_quotes = true;
        let note = self.add_note(&quote, at);
        let fact_id = FactId::new(self.next_id("f"));
        self.facts.push(fact_id.clone());
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.beliefs.push(assertion_id.clone());
        let body = match kind {
            1 => AssertionBody::Subtype {
                subject: subject.clone(),
                value: value.clone(),
            },
            2 => AssertionBody::Preference {
                subject: subject.clone(),
                value: value.clone(),
            },
            _ => AssertionBody::Alias {
                subject: subject.clone(),
                value: value.clone(),
            },
        };
        let project = scoped.then(|| self.projects[rng.usize(self.projects.len())].clone());
        let speaker = self.people.first().cloned();
        if speaker.is_some() {
            self.features.person_speaker = true;
        }
        let mut assertions = vec![Assertion {
            v: VERSION,
            id: assertion_id,
            device: "d_history".into(),
            batch: batch.clone(),
            at,
            origin: AssertionOrigin::Inference,
            status: Status::Unconfirmed,
            project: project.clone(),
            generated_from: Some(note.id.clone()),
            body: body.clone(),
            valid_from: None,
            valid_until: None,
            sources: vec![AssertionSource {
                note: note.id.clone(),
                fact: Some(fact_id.clone()),
                quote: note.text.clone(),
            }],
            depends_on: vec![],
            replaces: vec![],
        }];
        if rng.flag() {
            self.features.twin_assertion = true;
            let twin_id = AssertionId::new(self.next_id("a"));
            self.beliefs.push(twin_id.clone());
            assertions.push(Assertion {
                v: VERSION,
                id: twin_id,
                device: "d_history".into(),
                batch: batch.clone(),
                at,
                origin: AssertionOrigin::Inference,
                status: Status::Unconfirmed,
                project,
                generated_from: Some(note.id.clone()),
                body,
                valid_from: None,
                valid_until: None,
                sources: vec![AssertionSource {
                    note: note.id.clone(),
                    fact: Some(fact_id.clone()),
                    quote: note.text.clone(),
                }],
                depends_on: vec![],
                replaces: vec![],
            });
        }
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Fact(Fact {
                id: fact_id.clone(),
                note: note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Note { tags: vec![] },
                when: Some(When::Day(at.date_naive())),
                when_text: None,
                quote: note.text.clone(),
                speaker,
                status: Status::Confirmed,
                doubts: vec![],
                by: "oracle".into(),
                at,
            })],
            vec![],
            assertions,
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
    }

    fn add_depends_or_replace(&mut self, rng: &mut Rng, concurrent: bool) {
        self.add_depends_or_replace_mode(rng, concurrent, false);
    }

    fn add_depends_ref(&mut self, rng: &mut Rng) {
        self.add_depends_or_replace_mode(rng, false, true);
    }

    fn add_depends_or_replace_mode(&mut self, rng: &mut Rng, concurrent: bool, force_depends: bool) {
        if self.links.len() < 2 {
            self.add_edge(rng, 0, false);
            self.add_edge(rng, 0, false);
        }
        if self.links.is_empty() {
            return;
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let pred = self.links[rng.usize(self.links.len())].clone();
        let from = self.items[0].clone();
        let to = self.items.get(1).cloned().unwrap_or_else(|| from.clone());
        if from == to {
            return;
        }
        let quote = format!(
            "{} is part of {}",
            self.name_of(&from),
            self.name_of(&to)
        );
        let note = self.add_note(&quote, at);
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.links.push(assertion_id.clone());
        let (depends_on, replaces) = if !force_depends && (concurrent || rng.flag()) {
            self.features.replaces_chain = true;
            if concurrent {
                self.features.concurrent_successors = true;
            }
            (vec![], vec![pred.clone()])
        } else {
            self.features.depends_on_ref = true;
            (vec![pred.clone()], vec![])
        };
        let mut assertions = vec![Assertion {
            v: VERSION,
            id: assertion_id.clone(),
            device: "d_history".into(),
            batch: batch.clone(),
            at,
            origin: AssertionOrigin::Inference,
            status: Status::Confirmed,
            project: Some(self.projects[0].clone()),
            generated_from: Some(note.id.clone()),
            body: AssertionBody::PartOf { from, to },
            valid_from: None,
            valid_until: None,
            sources: vec![AssertionSource {
                note: note.id.clone(),
                fact: None,
                quote: note.text.clone(),
            }],
            depends_on,
            replaces,
        }];
        if concurrent {
            let other = AssertionId::new(self.next_id("a"));
            self.links.push(other.clone());
            assertions.push(Assertion {
                v: VERSION,
                id: other,
                device: "d_history".into(),
                batch: batch.clone(),
                at,
                origin: AssertionOrigin::Inference,
                status: Status::Confirmed,
                project: Some(self.projects[0].clone()),
                generated_from: Some(note.id.clone()),
                body: AssertionBody::RelatedTo {
                    from: self.items[0].clone(),
                    to: self.items[1].clone(),
                },
                valid_from: None,
                valid_until: None,
                sources: vec![AssertionSource {
                    note: note.id.clone(),
                    fact: None,
                    quote: note.text.clone(),
                }],
                depends_on: vec![],
                replaces: vec![pred],
            });
        }
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![],
            assertions,
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
    }

    fn add_supersedes(&mut self, rng: &mut Rng) {
        if self.links.len() < 2 {
            self.add_edge(rng, 0, false);
            self.add_edge(rng, 0, false);
        }
        if self.links.len() < 2 {
            return;
        }
        self.features.supersedes = true;
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let from = self.links[rng.usize(self.links.len())].clone();
        let to = self.links[rng.usize(self.links.len())].clone();
        if from == to {
            return;
        }
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.beliefs.push(assertion_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![],
            vec![Assertion {
                v: VERSION,
                id: assertion_id,
                device: "d_history".into(),
                batch,
                at,
                origin: AssertionOrigin::Owner,
                status: Status::Confirmed,
                project: None,
                generated_from: None,
                body: AssertionBody::Supersedes { from, to },
                valid_from: None,
                valid_until: None,
                sources: vec![],
                depends_on: vec![],
                replaces: vec![],
            }],
            vec![],
        );
    }

    fn decide(&mut self, rng: &mut Rng, action: DecisionAction, exclude: bool) {
        let pool: Vec<_> = self
            .links
            .iter()
            .chain(self.beliefs.iter())
            .cloned()
            .collect();
        if pool.is_empty() {
            self.add_edge(rng, 0, false);
        }
        let pool: Vec<_> = self
            .links
            .iter()
            .chain(self.beliefs.iter())
            .cloned()
            .collect();
        if pool.is_empty() {
            return;
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let mut targets = vec![recent_id(rng, &pool)];
        if let Some(last) = self.decisions.last().cloned() {
            if rng.flag() {
                if let Some(prior) = self.decision_targets(&last) {
                    if let Some(shared) = prior.first() {
                        if shared != &targets[0] {
                            targets.push(shared.clone());
                            self.features.overlapping_targets = true;
                            self.features.multi_target_decision = true;
                        }
                    }
                }
            }
        }
        if pool.len() > 1 && rng.flag() {
            let extra = recent_id(rng, &pool);
            if extra != targets[0] && !targets.contains(&extra) {
                targets.push(extra);
                self.features.multi_target_decision = true;
            }
        }
        let mut predecessor_heads = vec![];
        if !self.decisions.is_empty() && rng.usize(3) == 0 {
            predecessor_heads.push(self.decisions[rng.usize(self.decisions.len())].clone());
            self.features.predecessor_heads = true;
        }
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.decisions.push(assertion_id.clone());
        let exclusion = if exclude {
            self.features.belief_exclusion = true;
            self.exclusion_for_target(&targets[0])
        } else {
            None
        };
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![],
            vec![Assertion {
                v: VERSION,
                id: assertion_id,
                device: "d_history".into(),
                batch,
                at,
                origin: AssertionOrigin::Owner,
                status: Status::Confirmed,
                project: None,
                generated_from: None,
                body: AssertionBody::Decision {
                    action,
                    targets,
                    predecessor_heads,
                    exclusion,
                },
                valid_from: None,
                valid_until: None,
                sources: vec![],
                depends_on: vec![],
                replaces: vec![],
            }],
            vec![],
        );
    }

    fn decision_targets(&self, id: &AssertionId) -> Option<Vec<AssertionId>> {
        self.k.assertions.iter().find(|assertion| assertion.id == *id).and_then(|assertion| {
            match &assertion.body {
                AssertionBody::Decision { targets, .. } => Some(targets.clone()),
                _ => None,
            }
        })
    }

    fn exclusion_for_target(&mut self, target: &AssertionId) -> Option<MemoryExclusion> {
        let assertion = self
            .k
            .assertions
            .iter()
            .find(|assertion| assertion.id == *target)?
            .clone();
        let project = assertion
            .project
            .clone()
            .unwrap_or_else(|| self.projects[0].clone());
        match &assertion.body {
            AssertionBody::PartOf { from, to } => {
                self.features.twin_exclusion = true;
                Some(MemoryExclusion::Edge(ScopeExclusion {
                    project,
                    kind: EdgeKind::PartOf,
                    from: from.clone(),
                    to: to.clone(),
                }))
            }
            AssertionBody::RelatedTo { from, to } => {
                self.features.twin_exclusion = true;
                Some(MemoryExclusion::Edge(ScopeExclusion {
                    project,
                    kind: EdgeKind::RelatedTo,
                    from: from.clone(),
                    to: to.clone(),
                }))
            }
            AssertionBody::DependsOn { from, to } => {
                self.features.twin_exclusion = true;
                Some(MemoryExclusion::Edge(ScopeExclusion {
                    project,
                    kind: EdgeKind::DependsOn,
                    from: from.clone(),
                    to: to.clone(),
                }))
            }
            AssertionBody::BlockedBy {
                from, to: Some(to), ..
            } => {
                self.features.twin_exclusion = true;
                Some(MemoryExclusion::Edge(ScopeExclusion {
                    project,
                    kind: EdgeKind::BlockedBy,
                    from: from.clone(),
                    to: to.clone(),
                }))
            }
            _ => belief_exclusion(&assertion.body, assertion.project.clone()),
        }
    }

    fn push_decision(
        &mut self,
        action: DecisionAction,
        targets: Vec<AssertionId>,
        predecessor_heads: Vec<AssertionId>,
        exclusion: Option<MemoryExclusion>,
    ) {
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.decisions.push(assertion_id.clone());
        if !predecessor_heads.is_empty() {
            self.features.predecessor_heads = true;
        }
        if targets.len() > 1 {
            self.features.multi_target_decision = true;
        }
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![],
            vec![Assertion {
                v: VERSION,
                id: assertion_id,
                device: "d_history".into(),
                batch,
                at,
                origin: AssertionOrigin::Owner,
                status: Status::Confirmed,
                project: None,
                generated_from: None,
                body: AssertionBody::Decision {
                    action,
                    targets,
                    predecessor_heads,
                    exclusion,
                },
                valid_from: None,
                valid_until: None,
                sources: vec![],
                depends_on: vec![],
                replaces: vec![],
            }],
            vec![],
        );
    }

    fn overlapping_conflict(&mut self, rng: &mut Rng) {
        // Fresh items cannot already share a merge class, so the sibling edge
        // is not pulled in through endpoint expansion.
        self.create_item_capped(rng, 32);
        self.create_item_capped(rng, 32);
        self.create_item_capped(rng, 32);
        if self.items.len() < 3 {
            return;
        }
        let parent = self.items[self.items.len() - 2].clone();
        let first = self.push_part_of(self.items[self.items.len() - 3].clone(), parent.clone());
        let second = self.push_part_of(self.items[self.items.len() - 1].clone(), parent);
        if first == second {
            return;
        }
        self.features.overlapping_targets = true;
        self.push_decision(
            DecisionAction::Confirm,
            vec![first, second.clone()],
            vec![],
            None,
        );
        self.push_decision(DecisionAction::Reject, vec![second], vec![], None);
    }

    fn push_part_of(&mut self, from: EntityId, to: EntityId) -> AssertionId {
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let quote = format!("{} is part of {}", self.name_of(&from), self.name_of(&to));
        let note = self.add_note(&quote, at);
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.links.push(assertion_id.clone());
        self.features.named_quotes = true;
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![],
            vec![Assertion {
                v: VERSION,
                id: assertion_id.clone(),
                device: "d_history".into(),
                batch: batch.clone(),
                at,
                origin: AssertionOrigin::Inference,
                status: Status::Unconfirmed,
                project: Some(self.projects[0].clone()),
                generated_from: Some(note.id.clone()),
                body: AssertionBody::PartOf { from, to },
                valid_from: None,
                valid_until: None,
                sources: vec![AssertionSource {
                    note: note.id.clone(),
                    fact: None,
                    quote: note.text.clone(),
                }],
                depends_on: vec![],
                replaces: vec![],
            }],
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
        assertion_id
    }

    fn push_related(&mut self, from: EntityId, to: EntityId) -> AssertionId {
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let quote = format!(
            "{} is related to {}",
            self.name_of(&from),
            self.name_of(&to)
        );
        let note = self.add_note(&quote, at);
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.links.push(assertion_id.clone());
        self.features.named_quotes = true;
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![],
            vec![Assertion {
                v: VERSION,
                id: assertion_id.clone(),
                device: "d_history".into(),
                batch: batch.clone(),
                at,
                origin: AssertionOrigin::Inference,
                status: Status::Unconfirmed,
                project: Some(self.projects[0].clone()),
                generated_from: Some(note.id.clone()),
                body: AssertionBody::RelatedTo { from, to },
                valid_from: None,
                valid_until: None,
                sources: vec![AssertionSource {
                    note: note.id.clone(),
                    fact: None,
                    quote: note.text.clone(),
                }],
                depends_on: vec![],
                replaces: vec![],
            }],
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
        assertion_id
    }

    fn twin_exclusion_release(&mut self, rng: &mut Rng) {
        self.create_item_capped(rng, 32);
        self.create_item_capped(rng, 32);
        if self.items.len() < 2 {
            return;
        }
        let from = self.items[self.items.len() - 2].clone();
        let to = self.items[self.items.len() - 1].clone();
        if from == to {
            return;
        }
        // RelatedTo twins are not pulled through part_of_out, so the forgotten
        // twin is reachable only through a matching exclusion.
        let first = self.push_related(from.clone(), to.clone());
        let _twin = self.push_related(from, to);
        self.features.twin_assertion = true;
        self.features.related_to = true;
        self.features.belief_exclusion = true;
        let exclusion = self.exclusion_for_target(&first);
        self.push_decision(
            DecisionAction::Forget,
            vec![first.clone()],
            vec![],
            exclusion,
        );
        self.push_decision(DecisionAction::Confirm, vec![first], vec![], None);
    }

    fn undo(&mut self, rng: &mut Rng) {
        if self.decisions.is_empty() {
            return self.decide(rng, DecisionAction::Confirm, false);
        }
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let target = self.decisions[rng.usize(self.decisions.len())].clone();
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.decisions.push(assertion_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![],
            vec![],
            vec![Assertion {
                v: VERSION,
                id: assertion_id,
                device: "d_history".into(),
                batch,
                at,
                origin: AssertionOrigin::Owner,
                status: Status::Confirmed,
                project: None,
                generated_from: None,
                body: AssertionBody::Decision {
                    action: DecisionAction::Reverse,
                    targets: vec![target],
                    predecessor_heads: vec![],
                    exclusion: None,
                },
                valid_from: None,
                valid_until: None,
                sources: vec![],
                depends_on: vec![],
                replaces: vec![],
            }],
            vec![],
        );
    }

    fn set_validity(&mut self, rng: &mut Rng) {
        if self.links.is_empty() {
            self.add_edge(rng, 0, false);
        }
        if self.links.is_empty() {
            return;
        }
        self.features.validity_window = true;
        let id = self.links[rng.usize(self.links.len())].clone();
        let today = (t0() + secs(self.tick)).date_naive();
        if let Some(assertion) = self.k.assertions.iter_mut().find(|a| a.id == id) {
            if rng.flag() {
                assertion.valid_from = Some(today.succ_opt().unwrap_or(today));
            } else {
                assertion.valid_until = Some(today);
            }
        }
        self.later_day();
        self.create_item(rng);
        self.later_day();
        self.add_alias(rng);
    }

    fn registry_correction(&mut self, rng: &mut Rng, kind: u8) {
        let target = if !self.people.is_empty() {
            self.people[rng.usize(self.people.len())].clone()
        } else if !self.items.is_empty() {
            self.items[rng.usize(self.items.len())].clone()
        } else {
            return self.create_item(rng);
        };
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let correction_id = FactId::new(self.next_id("c"));
        self.corrections.push(correction_id.clone());
        let op = match kind {
            0 => {
                self.features.confirm_entity = true;
                CorrectionOp::ConfirmEntity { entity: target }
            }
            1 => {
                self.features.retract_entity = true;
                CorrectionOp::RetractEntity { entity: target }
            }
            _ => {
                let exclude = kind == 3;
                if exclude {
                    self.features.retract_alias_exclude = true;
                } else {
                    self.features.retract_alias = true;
                }
                CorrectionOp::RetractAlias {
                    entity: target,
                    alias: format!("alias {}", self.seq.saturating_sub(1)),
                    exclude,
                }
            }
        };
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Correction(Correction {
                id: correction_id,
                batch,
                op,
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at,
            })],
            vec![],
            vec![],
            vec![],
        );
    }

    fn merge_work(&mut self, rng: &mut Rng) {
        if self.work_facts.len() < 2 {
            self.create_item(rng);
            self.create_item(rng);
        }
        if self.work_facts.len() < 2 {
            return;
        }
        self.features.merge_work = true;
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let primary = self.work_facts[rng.usize(self.work_facts.len())].clone();
        let secondary = self.work_facts[rng.usize(self.work_facts.len())].clone();
        if primary == secondary {
            return;
        }
        let correction_id = FactId::new(self.next_id("c"));
        self.corrections.push(correction_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Correction(Correction {
                id: correction_id,
                batch,
                op: CorrectionOp::MergeWork { primary, secondary },
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at,
            })],
            vec![],
            vec![],
            vec![],
        );
    }

    fn undo_correction(&mut self, rng: &mut Rng) {
        let target = if rng.flag() && !self.merges.is_empty() {
            self.features.undo_merge = true;
            self.merges[rng.usize(self.merges.len())].clone()
        } else if !self.replaces.is_empty() {
            self.features.undo_replace = true;
            self.replaces[rng.usize(self.replaces.len())].clone()
        } else if !self.corrections.is_empty() {
            self.corrections[rng.usize(self.corrections.len())].clone()
        } else {
            return;
        };
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let correction_id = FactId::new(self.next_id("c"));
        self.corrections.push(correction_id.clone());
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Correction(Correction {
                id: correction_id,
                batch,
                op: CorrectionOp::Retract { fact: target },
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at,
            })],
            vec![],
            vec![],
            vec![],
        );
    }

    fn plan_item(&mut self, rng: &mut Rng) {
        if self.items.is_empty() {
            return self.create_item(rng);
        }
        self.features.planned = true;
        let at = self.at();
        let batch = BatchId::new(self.next_id("b"));
        let item = self.items[rng.usize(self.items.len())].clone();
        let quote = format!("Plan {}", self.name_of(&item));
        let note = self.add_note(&quote, at);
        let fact_id = FactId::new(self.next_id("f"));
        self.facts.push(fact_id.clone());
        let assertion_id = AssertionId::new(self.next_id("a"));
        self.push_batch(
            batch.clone(),
            at,
            vec![Record::Fact(Fact {
                id: fact_id.clone(),
                note: note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Plan,
                    item,
                    project: Some(self.projects[0].clone()),
                    to_status: Some(ItemStatus::Open),
                    to: None,
                    due: None,
                    text: Some(quote),
                },
                when: Some(When::Day(at.date_naive())),
                when_text: None,
                quote: note.text.clone(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "oracle".into(),
                at,
            })],
            vec![],
            vec![Assertion {
                v: VERSION,
                id: assertion_id,
                device: "d_history".into(),
                batch: batch.clone(),
                at,
                origin: AssertionOrigin::Extraction,
                status: Status::Confirmed,
                project: Some(self.projects[0].clone()),
                generated_from: Some(note.id.clone()),
                body: AssertionBody::Event {
                    fact: fact_id,
                    role: EventRole::Planned,
                    basis: EventBasis::Explicit,
                    when: Some(When::Day(at.date_naive())),
                    condition: None,
                    reason: None,
                },
                valid_from: None,
                valid_until: None,
                sources: vec![AssertionSource {
                    note: note.id.clone(),
                    fact: None,
                    quote: note.text.clone(),
                }],
                depends_on: vec![],
                replaces: vec![],
            }],
            vec![FiledLine {
                note: note.id,
                batch,
                outcome: Outcome::Filed,
                at,
            }],
        );
    }

    fn parent_chain(&mut self, rng: &mut Rng) {
        while self.items.len() < 4 {
            self.create_item(rng);
        }
        if self.items.len() < 4 {
            return;
        }
        self.features.parent_chain = true;
        let len = 2 + rng.usize(3);
        for i in 0..len.min(self.items.len() - 1) {
            let at = self.at();
            let batch = BatchId::new(self.next_id("b"));
            let from = self.items[i].clone();
            let to = self.items[i + 1].clone();
            let quote = format!("{} is part of {}", self.name_of(&from), self.name_of(&to));
            self.features.named_quotes = true;
            let note = self.add_note(&quote, at);
            let assertion_id = AssertionId::new(self.next_id("a"));
            self.links.push(assertion_id.clone());
            self.push_batch(
                batch.clone(),
                at,
                vec![],
                vec![],
                vec![Assertion {
                    v: VERSION,
                    id: assertion_id,
                    device: "d_history".into(),
                    batch: batch.clone(),
                    at,
                    origin: AssertionOrigin::Inference,
                    status: Status::Unconfirmed,
                    project: Some(self.projects[0].clone()),
                    generated_from: Some(note.id.clone()),
                    body: AssertionBody::PartOf { from, to },
                    valid_from: None,
                    valid_until: None,
                    sources: vec![AssertionSource {
                        note: note.id.clone(),
                        fact: None,
                        quote: note.text.clone(),
                    }],
                    depends_on: vec![],
                    replaces: vec![],
                }],
                vec![FiledLine {
                    note: note.id,
                    batch: batch.clone(),
                    outcome: Outcome::Filed,
                    at,
                }],
            );
        }
        if rng.flag() {
            self.features.parent_cycle = true;
            let at = self.at();
            let batch = BatchId::new(self.next_id("b"));
            let from = self.items[len.min(self.items.len() - 1)].clone();
            let to = self.items[0].clone();
            if from != to {
                let quote = format!("{} is part of {}", self.name_of(&from), self.name_of(&to));
                let note = self.add_note(&quote, at);
                let assertion_id = AssertionId::new(self.next_id("a"));
                self.links.push(assertion_id.clone());
                self.push_batch(
                    batch.clone(),
                    at,
                    vec![],
                    vec![],
                    vec![Assertion {
                        v: VERSION,
                        id: assertion_id,
                        device: "d_history".into(),
                        batch,
                        at,
                        origin: AssertionOrigin::Inference,
                        status: Status::Unconfirmed,
                        project: Some(self.projects[0].clone()),
                        generated_from: Some(note.id.clone()),
                        body: AssertionBody::PartOf { from, to },
                        valid_from: None,
                        valid_until: None,
                        sources: vec![AssertionSource {
                            note: note.id.clone(),
                            fact: None,
                            quote: note.text.clone(),
                        }],
                        depends_on: vec![],
                        replaces: vec![],
                    }],
                    vec![],
                );
            }
        }
    }

    fn same_timestamp_pair(&mut self, rng: &mut Rng) {
        self.features.same_timestamp = true;
        let at = t0() + secs(self.tick);
        if self.items.is_empty() {
            self.create_item(rng);
        }
        let item = self.items[0].clone();
        for label in ["same a", "same b"] {
            let batch = BatchId::new(self.next_id("b"));
            self.k.entities.push(EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Alias {
                    id: item.clone(),
                    alias: format!("{label} {}", self.seq),
                },
                status: Status::Confirmed,
                at,
            });
            self.k.batch_ends.insert(batch, at);
        }
    }

    fn late_batch(&mut self, rng: &mut Rng) {
        self.features.late_batch = true;
        let late_at = t0() + secs(5);
        let batch = BatchId::new(self.next_id("b_late"));
        if self.items.is_empty() {
            self.create_item(rng);
        }
        let item = self.items[0].clone();
        self.k.entities.push(EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Alias {
                id: item,
                alias: format!("late {}", self.seq),
            },
            status: Status::Confirmed,
            at: late_at,
        });
        self.k.batch_ends.insert(batch, late_at);
    }

    fn shuffle_logs(&mut self, rng: &mut Rng) {
        fn shuffle<T>(items: &mut [T], rng: &mut Rng) {
            for i in (1..items.len()).rev() {
                let j = rng.usize(i + 1);
                items.swap(i, j);
            }
        }
        shuffle(&mut self.k.records, rng);
        shuffle(&mut self.k.entities, rng);
        shuffle(&mut self.k.assertions, rng);
        shuffle(&mut self.k.filed, rng);
        shuffle(&mut self.notes, rng);
        self.features.shuffled = true;
    }
}

fn recent_id(rng: &mut Rng, pool: &[AssertionId]) -> AssertionId {
    let window = pool.len().min(5);
    pool[pool.len() - 1 - rng.usize(window)].clone()
}

fn belief_exclusion(body: &AssertionBody, project: Option<EntityId>) -> Option<MemoryExclusion> {
    let belief = match body {
        AssertionBody::Alias { subject, value } => BeliefKey::Alias {
            subject: subject.clone(),
            value: value.clone(),
        },
        AssertionBody::Subtype { subject, value } => BeliefKey::Subtype {
            subject: subject.clone(),
            value: value.clone(),
        },
        AssertionBody::Preference { subject, value } => BeliefKey::Preference {
            subject: subject.clone(),
            value: value.clone(),
        },
        AssertionBody::Supersedes { from, to } => BeliefKey::Supersedes {
            from: from.clone(),
            to: to.clone(),
        },
        _ => return None,
    };
    Some(MemoryExclusion::Belief(BeliefExclusion { project, belief }))
}

type RowSignature = (
    String,
    bool,
    bool,
    Option<EntityId>,
    chrono::DateTime<chrono::FixedOffset>,
);

fn row_signature(memory: &Memory) -> BTreeMap<String, RowSignature> {
    memory
        .memory_entries(&MemoryFilter::default())
        .into_iter()
        .map(|row| {
            (
                row.key,
                (row.belief, row.active, row.confirmed, row.project, row.at),
            )
        })
        .collect()
}

fn compare_history(history: &History, label: &str) {
    let (fast, oracle) = feedback::display_change_maps(&history.k, &history.notes);
        if fast != oracle {
        let keys: BTreeSet<_> = fast.keys().chain(oracle.keys()).cloned().collect();
        let differing: Vec<_> = keys
            .iter()
            .filter(|key| fast.get(*key) != oracle.get(*key))
            .cloned()
            .collect();
        panic!(
            "last-change map diverged for {label}; differing keys: {differing:?}\nfast={fast:?}\noracle={oracle:?}"
        );
    }
    let memory = Memory::from_parts(history.notes.clone(), history.k.clone());
    let rows = memory.memory_entries(&MemoryFilter::default());
    let preview_ids: Vec<_> = history.links.iter().take(3).cloned().collect();
    if !preview_ids.is_empty() {
        let preview = memory.decision_preview(&preview_ids).unwrap();
        for candidate in preview.candidates {
            let listed = rows.iter().find(|row| row.key == candidate.key).unwrap();
            assert_eq!(&candidate, listed, "preview row diverged for {label}");
        }
    }
}

fn build_history(seed: u64) -> History {
    let mut rng = Rng::new(seed);
    let mut history = History::new();
    history.seed_projects();
    history.create_item(&mut rng);
    history.create_item(&mut rng);
    history.create_unconfirmed_person(&mut rng);
    // Guarantee every closure-sensitive case appears even when the random walk
    // misses a rare arm.
    history.add_alias(&mut rng);
    history.add_belief(&mut rng, 0, false);
    history.add_belief(&mut rng, 1, false);
    history.add_belief(&mut rng, 2, false);
    history.late_batch(&mut rng);
    history.alias_project_with_facts(&mut rng);
    history.add_edge(&mut rng, 2, false);
    history.add_depends_ref(&mut rng);
    history.set_validity(&mut rng);
    history.parent_chain(&mut rng);
    history.add_edge(&mut rng, 0, true);
    history.merge_work(&mut rng);
    history.add_edge(&mut rng, 3, false);
    history.decide(&mut rng, DecisionAction::Confirm, false);
    if let (Some(target), Some(head)) = (
        history.links.last().cloned(),
        history.decisions.last().cloned(),
    ) {
        history.push_decision(DecisionAction::Reject, vec![target], vec![head], None);
    }
    history.merge_items(&mut rng);
    history.registry_correction(&mut rng, 0);
    history.registry_correction(&mut rng, 1);
    history.registry_correction(&mut rng, 2);
    history.registry_correction(&mut rng, 3);
    history.replace_fact(&mut rng, true);
    history.undo_correction(&mut rng);
    history.add_depends_or_replace(&mut rng, true);
    history.plan_item(&mut rng);
    history.same_timestamp_pair(&mut rng);
    history.undo_correction(&mut rng);
    history.features.undo_merge = !history.merges.is_empty();
    let steps = 8 + rng.usize(4);
    for _ in 0..steps {
        match rng.usize(37) {
            0 => history.create_item(&mut rng),
            1 => history.replace_fact(&mut rng, false),
            2 => history.retract_fact(&mut rng),
            3 => history.add_alias(&mut rng),
            4 => history.merge_items(&mut rng),
            5 => history.move_project(&mut rng),
            6 => history.add_edge(&mut rng, 0, false),
            7 => history.decide(&mut rng, DecisionAction::Confirm, false),
            8 => history.decide(&mut rng, DecisionAction::Reject, false),
            9 => history.overlapping_conflict(&mut rng),
            10 => history.undo(&mut rng),
            11 => {
                history.undo(&mut rng);
                history.undo(&mut rng);
            }
            12 => history.add_edge(&mut rng, 0, true),
            13 => history.late_batch(&mut rng),
            14 => history.add_belief(&mut rng, 0, false),
            15 => history.add_belief(&mut rng, 0, true),
            16 => {
                let scoped = rng.flag();
                history.add_belief(&mut rng, 1, scoped);
            }
            17 => {
                let scoped = rng.flag();
                history.add_belief(&mut rng, 2, scoped);
            }
            18 => history.create_unconfirmed_person(&mut rng),
            19 => history.alias_project_with_facts(&mut rng),
            20 => history.add_edge(&mut rng, 1, false),
            21 => history.add_edge(&mut rng, 2, false),
            22 => history.add_edge(&mut rng, 3, false),
            23 => history.add_supersedes(&mut rng),
            24 => history.add_depends_or_replace(&mut rng, false),
            25 => history.add_depends_or_replace(&mut rng, true),
            26 => history.set_validity(&mut rng),
            27 => {
                let kind = rng.usize(4) as u8;
                history.registry_correction(&mut rng, kind);
            }
            28 => history.merge_work(&mut rng),
            29 => history.undo_correction(&mut rng),
            30 => history.replace_fact(&mut rng, true),
            31 => history.plan_item(&mut rng),
            32 => history.parent_chain(&mut rng),
            33 => history.same_timestamp_pair(&mut rng),
            34 => history.merge_entities_op(&mut rng),
            35 => history.twin_exclusion_release(&mut rng),
            _ => history.decide(&mut rng, DecisionAction::Forget, true),
        }
    }
    // Leave the concurrent sibling conflict and twin exclusion as the last
    // display changes so a missing neighbourhood edge cannot be overwritten.
    history.overlapping_conflict(&mut rng);
    history.twin_exclusion_release(&mut rng);
    history.shuffle_logs(&mut rng);
    history
}

fn count_feature(features: &Features) -> [(&'static str, bool); 35] {
    [
        ("alias_belief", features.alias_belief),
        ("subtype_belief", features.subtype_belief),
        ("preference_belief", features.preference_belief),
        ("belief_exclusion", features.belief_exclusion),
        ("person_speaker", features.person_speaker),
        ("project_alias_facts", features.project_alias_facts),
        ("related_to", features.related_to),
        ("depends_on_edge", features.depends_on_edge),
        ("blocked_by", features.blocked_by),
        ("supersedes", features.supersedes),
        ("depends_on_ref", features.depends_on_ref),
        ("replaces_chain", features.replaces_chain),
        ("concurrent_successors", features.concurrent_successors),
        ("multi_target_decision", features.multi_target_decision),
        ("overlapping_targets", features.overlapping_targets),
        ("twin_assertion", features.twin_assertion),
        ("twin_exclusion", features.twin_exclusion),
        ("predecessor_heads", features.predecessor_heads),
        ("validity_window", features.validity_window),
        ("unconfirmed_entity", features.unconfirmed_entity),
        ("confirm_entity", features.confirm_entity),
        ("retract_entity", features.retract_entity),
        ("retract_alias", features.retract_alias),
        ("retract_alias_exclude", features.retract_alias_exclude),
        ("merge_work", features.merge_work),
        ("undo_merge", features.undo_merge),
        ("undo_replace", features.undo_replace),
        ("replace_moves_item", features.replace_moves_item),
        ("planned", features.planned),
        ("named_quotes", features.named_quotes),
        ("parent_chain", features.parent_chain),
        ("parent_cycle", features.parent_cycle),
        ("same_timestamp", features.same_timestamp),
        ("late_batch", features.late_batch),
        ("shuffled", features.shuffled),
    ]
}

#[test]
fn randomized_histories_match_full_replay_oracle() {
    let seeds = std::env::var("PITH_REPLAY_SEEDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1u64);
    let start = std::env::var("PITH_REPLAY_SEED_START")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1u64);
    let mut changed_histories = 0usize;
    let mut nonempty_maps = 0usize;
    let mut coverage = BTreeMap::<&str, usize>::new();
    for seed in start..start + seeds {
        let history = build_history(seed);
        compare_history(&history, &format!("seed {seed}"));
        let (fast, _) = feedback::display_change_maps(&history.k, &history.notes);
        if !fast.is_empty() {
            nonempty_maps += 1;
        }
        let memory = Memory::from_parts(history.notes.clone(), history.k.clone());
        let mut early = History::new();
        early.seed_projects();
        early.create_item(&mut Rng::new(seed));
        let before = Memory::from_parts(early.notes, early.k);
        if row_signature(&before) != row_signature(&memory) {
            changed_histories += 1;
        }
        for (name, hit) in count_feature(&history.features) {
            if hit {
                *coverage.entry(name).or_default() += 1;
            }
        }
    }
    println!(
        "oracle histories={seeds} changed_histories={changed_histories} nonempty_maps={nonempty_maps}"
    );
    for (name, count) in &coverage {
        println!("feature {name}={count}");
    }
    let min_changed = (seeds / 4).max(1) as usize;
    assert!(
        changed_histories >= min_changed,
        "rows barely changed: {changed_histories} of {seeds} histories"
    );
    assert!(
        nonempty_maps >= min_changed,
        "last-change maps stayed empty: {nonempty_maps} of {seeds} histories"
    );
    for (name, _) in count_feature(&Features::default()) {
        let count = coverage.get(name).copied().unwrap_or(0);
        assert!(count > 0, "feature {name} was never exercised");
    }
}

#[test]
fn shuffled_and_late_logs_keep_the_same_rows() {
    let mut history = build_history(7);
    compare_history(&history, "seed 7 original");
    let original = Memory::from_parts(history.notes.clone(), history.k.clone());
    let original_rows = original.memory_entries(&MemoryFilter::default());
    let mut rng = Rng::new(99);
    history.shuffle_logs(&mut rng);
    compare_history(&history, "seed 7 shuffled");
    let shuffled = Memory::from_parts(history.notes.clone(), history.k.clone());
    // Excerpt order follows record order in the existing builder, so compare
    // the displayed fields the last-change replay is responsible for.
    let signature = |rows: Vec<pith_core::feedback::MemoryEntry>| {
        let mut rows: Vec<_> = rows
            .into_iter()
            .map(|row| (row.key, row.belief, row.active, row.confirmed, row.project, row.at))
            .collect();
        rows.sort();
        rows
    };
    assert_eq!(
        signature(original_rows),
        signature(shuffled.memory_entries(&MemoryFilter::default()))
    );
}

struct GapHistory {
    k: Knowledge,
    notes: Vec<Note>,
    n: i64,
}

impl GapHistory {
    fn new(items: &[&str]) -> Self {
        let mut history = Self {
            k: Knowledge {
                scoped_identity: true,
                ..Default::default()
            },
            notes: vec![],
            n: 0,
        };
        let (batch, at) = history.batch();
        let project = entity_id(EntityKind::Project, "Harbor");
        history.k.entities.push(EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Create {
                id: project.clone(),
                kind: EntityKind::Project,
                name: "Harbor".into(),
            },
            status: Status::Confirmed,
            at,
        });
        for item in items {
            history.k.entities.push(EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Create {
                    id: gap_item(item),
                    kind: EntityKind::Item,
                    name: (*item).into(),
                },
                status: Status::Confirmed,
                at,
            });
        }
        history
    }

    fn batch(&mut self) -> (BatchId, chrono::DateTime<chrono::FixedOffset>) {
        self.n += 1;
        let at = t0() + secs(60 * self.n);
        let batch = BatchId::new(format!("b_{:04}", self.n));
        self.k.batch_ends.insert(batch.clone(), at);
        (batch, at)
    }

    fn link(&mut self, id: &str, from: &str, to: &str) {
        let (batch, at) = self.batch();
        let note = Note {
            id: NoteId::new(format!("n_{id}")),
            device: "d".into(),
            captured_at: at,
            text: format!("{from} is part of {to}"),
        };
        self.k.captured.insert(note.id.clone(), at);
        self.k.assertions.push(Assertion {
            v: VERSION,
            id: AssertionId::new(id),
            device: "d".into(),
            batch,
            at,
            origin: AssertionOrigin::Inference,
            status: Status::Unconfirmed,
            project: Some(entity_id(EntityKind::Project, "Harbor")),
            generated_from: Some(note.id.clone()),
            body: AssertionBody::PartOf {
                from: gap_item(from),
                to: gap_item(to),
            },
            valid_from: None,
            valid_until: None,
            sources: vec![AssertionSource {
                note: note.id.clone(),
                fact: None,
                quote: note.text.clone(),
            }],
            depends_on: vec![],
            replaces: vec![],
        });
        self.notes.push(note);
    }

    fn decide(
        &mut self,
        id: &str,
        action: DecisionAction,
        targets: &[&str],
        heads: &[&str],
        exclusion: Option<MemoryExclusion>,
    ) {
        let (batch, at) = self.batch();
        self.k.assertions.push(Assertion {
            v: VERSION,
            id: AssertionId::new(id),
            device: "d".into(),
            batch,
            at,
            origin: AssertionOrigin::Owner,
            status: Status::Confirmed,
            project: None,
            generated_from: None,
            body: AssertionBody::Decision {
                action,
                targets: targets.iter().map(|t| AssertionId::new(*t)).collect(),
                predecessor_heads: heads.iter().map(|t| AssertionId::new(*t)).collect(),
                exclusion,
            },
            valid_from: None,
            valid_until: None,
            sources: vec![],
            depends_on: vec![],
            replaces: vec![],
        });
    }

    fn check(&self) {
        let (fast, full) = feedback::display_change_maps(&self.k, &self.notes);
        assert_eq!(fast, full);
    }
}

fn gap_item(name: &str) -> EntityId {
    entity_id(EntityKind::Item, name)
}

fn twin_exclusion() -> MemoryExclusion {
    MemoryExclusion::Edge(ScopeExclusion {
        project: entity_id(EntityKind::Project, "Harbor"),
        kind: EdgeKind::PartOf,
        from: gap_item("Login"),
        to: gap_item("Voucher"),
    })
}

/// Two devices disagree about B in a decision that also covers A.
#[test]
fn contested_sibling_target() {
    let mut history = GapHistory::new(&["Login", "Voucher", "Sorting"]);
    history.link("a_1", "Login", "Voucher");
    history.link("a_2", "Sorting", "Voucher");
    history.decide("d_1", DecisionAction::Confirm, &["a_1", "a_2"], &[], None);
    history.decide("d_2", DecisionAction::Reject, &["a_2"], &[], None);
    history.check();
}

/// Confirming the excluded link again releases the exclusion for its twin.
#[test]
fn exclusion_released_by_other_target() {
    let mut history = GapHistory::new(&["Login", "Voucher"]);
    history.link("a_1", "Login", "Voucher");
    history.link("a_2", "Login", "Voucher");
    history.decide(
        "d_1",
        DecisionAction::Forget,
        &["a_1"],
        &[],
        Some(twin_exclusion()),
    );
    history.decide("d_2", DecisionAction::Confirm, &["a_1"], &["d_1"], None);
    history.check();
}

/// The same release with empty predecessor heads, so the later decision is
/// reachable only through the shared target.
#[test]
fn exclusion_released_by_other_target_without_heads() {
    let mut history = GapHistory::new(&["Login", "Voucher"]);
    history.link("a_1", "Login", "Voucher");
    history.link("a_2", "Login", "Voucher");
    history.decide(
        "d_1",
        DecisionAction::Forget,
        &["a_1"],
        &[],
        Some(twin_exclusion()),
    );
    history.decide("d_2", DecisionAction::Confirm, &["a_1"], &[], None);
    history.check();
}
