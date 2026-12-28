//! Last display-change dates from per-row history neighbourhoods.
//!
//! A memory row's display depends on a small slice of history. The slice is
//! computed once from the full log, which over-approximates every prefix, then
//! replayed only over the batches that touch it. Display itself still comes
//! from the existing Registry / State / `build_entries_with_changes` path.

use crate::assertions::{Assertion, AssertionBody, BeliefKey, MemoryExclusion};
use crate::entities::{EntityKind, EntityOp, EntityRecord};
use crate::feedback::{
    build_entries_with_changes, display_view, knowledge_after_merge, knowledge_before,
    knowledge_through, snapshot, DisplayView,
};
use crate::ids::{AssertionId, BatchId, EntityId, FactId};
use crate::inbox::Note;
use crate::records::{Correction, CorrectionOp, FactBody, Record};
use crate::store::Knowledge;
use chrono::{DateTime, FixedOffset, NaiveDate};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(crate) fn replay(k: &Knowledge, notes: &[Note]) -> BTreeMap<String, DateTime<FixedOffset>> {
    let index = Index::build(k, notes);
    let rows = row_seeds(k, &index);
    let mut groups: BTreeMap<ClosureKey, Group> = BTreeMap::new();
    for row in rows {
        let closure = close(k, &index, &row);
        let key = closure.key();
        groups
            .entry(key)
            .or_insert_with(|| Group {
                closure,
                owners: BTreeSet::new(),
            })
            .owners
            .extend(row.owners);
    }
    replay_groups(k, notes, &index, groups.into_values().collect())
}

fn replay_groups(
    k: &Knowledge,
    notes: &[Note],
    index: &Index,
    groups: Vec<Group>,
) -> BTreeMap<String, DateTime<FixedOffset>> {
    let mut changed = BTreeMap::new();
    for group in &groups {
        replay_group(k, notes, index, group, &mut changed);
    }
    changed
}

struct Group {
    closure: Closure,
    owners: BTreeSet<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct ClosureKey {
    assertions: Vec<AssertionId>,
    facts: Vec<FactId>,
    corrections: Vec<FactId>,
    entities: Vec<EntityId>,
}

struct RowSeed {
    owners: BTreeSet<String>,
    assertions: Vec<AssertionId>,
    names: Vec<EntityId>,
    endpoints: Vec<EntityId>,
    excerpts: Vec<EntityId>,
    corrections: Vec<FactId>,
}

struct Index {
    assertions: BTreeMap<AssertionId, usize>,
    by_subject: BTreeMap<EntityId, Vec<AssertionId>>,
    refs_to: BTreeMap<AssertionId, Vec<AssertionId>>,
    replaces_of: BTreeMap<AssertionId, Vec<AssertionId>>,
    facts: BTreeMap<FactId, usize>,
    facts_by_item: BTreeMap<EntityId, Vec<FactId>>,
    facts_involving: BTreeMap<EntityId, Vec<FactId>>,
    events_for_fact: BTreeMap<FactId, Vec<AssertionId>>,
    corrections: BTreeMap<FactId, usize>,
    corrections_targeting: BTreeMap<FactId, Vec<FactId>>,
    entity_corrections: BTreeMap<EntityId, Vec<FactId>>,
    entity_records: BTreeMap<EntityId, Vec<usize>>,
    part_of_out: BTreeMap<EntityId, Vec<AssertionId>>,
    roots: HashMap<EntityId, EntityId>,
    members: HashMap<EntityId, Vec<EntityId>>,
    batches: Vec<(DateTime<FixedOffset>, BatchId)>,
    running_at: Vec<DateTime<FixedOffset>>,
    batch_assertions: BTreeMap<BatchId, Vec<AssertionId>>,
    batch_records: BTreeMap<BatchId, Vec<usize>>,
    batch_entities: BTreeMap<BatchId, Vec<usize>>,
    exclusions_for: BTreeMap<EntityId, Vec<AssertionId>>,
    retract_alias_for: BTreeMap<EntityId, Vec<FactId>>,
    notes_by_id: HashMap<crate::ids::NoteId, usize>,
}

impl Index {
    fn build(k: &Knowledge, notes: &[Note]) -> Self {
        let mut assertions = BTreeMap::new();
        let mut by_subject: BTreeMap<EntityId, Vec<AssertionId>> = BTreeMap::new();
        let mut refs_to: BTreeMap<AssertionId, Vec<AssertionId>> = BTreeMap::new();
        let mut replaces_of: BTreeMap<AssertionId, Vec<AssertionId>> = BTreeMap::new();
        let mut events_for_fact: BTreeMap<FactId, Vec<AssertionId>> = BTreeMap::new();
        let mut part_of_out: BTreeMap<EntityId, Vec<AssertionId>> = BTreeMap::new();
        let mut batch_assertions: BTreeMap<BatchId, Vec<AssertionId>> = BTreeMap::new();
        let mut exclusions_for: BTreeMap<EntityId, Vec<AssertionId>> = BTreeMap::new();
        for (i, assertion) in k.assertions.iter().enumerate() {
            assertions.insert(assertion.id.clone(), i);
            batch_assertions
                .entry(assertion.batch.clone())
                .or_default()
                .push(assertion.id.clone());
            for subject in assertion_entities(assertion) {
                by_subject
                    .entry(subject)
                    .or_default()
                    .push(assertion.id.clone());
            }
            for referenced in assertion_refs(assertion) {
                refs_to
                    .entry(referenced)
                    .or_default()
                    .push(assertion.id.clone());
            }
            for pred in &assertion.replaces {
                replaces_of
                    .entry(pred.clone())
                    .or_default()
                    .push(assertion.id.clone());
            }
            if let AssertionBody::PartOf { from, .. } = &assertion.body {
                part_of_out
                    .entry(from.clone())
                    .or_default()
                    .push(assertion.id.clone());
            }
            if let AssertionBody::Event { fact, .. } = &assertion.body {
                events_for_fact
                    .entry(fact.clone())
                    .or_default()
                    .push(assertion.id.clone());
            }
            if let AssertionBody::Decision {
                exclusion: Some(scope),
                ..
            } = &assertion.body
            {
                for id in exclusion_entities(scope) {
                    exclusions_for
                        .entry(id)
                        .or_default()
                        .push(assertion.id.clone());
                }
            }
        }

        let mut facts = BTreeMap::new();
        let mut facts_by_item: BTreeMap<EntityId, Vec<FactId>> = BTreeMap::new();
        let mut facts_involving: BTreeMap<EntityId, Vec<FactId>> = BTreeMap::new();
        let mut corrections = BTreeMap::new();
        let mut corrections_targeting: BTreeMap<FactId, Vec<FactId>> = BTreeMap::new();
        let mut entity_corrections: BTreeMap<EntityId, Vec<FactId>> = BTreeMap::new();
        let mut retract_alias_for: BTreeMap<EntityId, Vec<FactId>> = BTreeMap::new();
        let mut batch_records: BTreeMap<BatchId, Vec<usize>> = BTreeMap::new();
        let mut replace_bodies: BTreeMap<FactId, Vec<FactBody>> = BTreeMap::new();
        for (i, record) in k.records.iter().enumerate() {
            match record {
                Record::Fact(fact) => {
                    facts.insert(fact.id.clone(), i);
                    batch_records.entry(fact.batch.clone()).or_default().push(i);
                    index_fact_body(
                        &fact.id,
                        &fact.body,
                        fact.speaker.as_ref(),
                        &mut facts_by_item,
                        &mut facts_involving,
                    );
                }
                Record::Correction(correction) => {
                    corrections.insert(correction.id.clone(), i);
                    batch_records
                        .entry(correction.batch.clone())
                        .or_default()
                        .push(i);
                    match &correction.op {
                        CorrectionOp::Retract { fact }
                        | CorrectionOp::Confirm { fact }
                        | CorrectionOp::Replace { fact, .. } => {
                            corrections_targeting
                                .entry(fact.clone())
                                .or_default()
                                .push(correction.id.clone());
                            if let CorrectionOp::Replace { with, .. } = &correction.op {
                                replace_bodies
                                    .entry(fact.clone())
                                    .or_default()
                                    .push(with.clone());
                            }
                        }
                        CorrectionOp::MergeWork { primary, secondary } => {
                            corrections_targeting
                                .entry(primary.clone())
                                .or_default()
                                .push(correction.id.clone());
                            corrections_targeting
                                .entry(secondary.clone())
                                .or_default()
                                .push(correction.id.clone());
                        }
                        CorrectionOp::MergeEntity { from, into } => {
                            entity_corrections
                                .entry(from.clone())
                                .or_default()
                                .push(correction.id.clone());
                            entity_corrections
                                .entry(into.clone())
                                .or_default()
                                .push(correction.id.clone());
                        }
                        CorrectionOp::ConfirmEntity { entity }
                        | CorrectionOp::RetractEntity { entity }
                        | CorrectionOp::RetractAlias { entity, .. } => {
                            entity_corrections
                                .entry(entity.clone())
                                .or_default()
                                .push(correction.id.clone());
                            if matches!(correction.op, CorrectionOp::RetractAlias { .. }) {
                                retract_alias_for
                                    .entry(entity.clone())
                                    .or_default()
                                    .push(correction.id.clone());
                            }
                        }
                    }
                }
            }
        }
        for (fact_id, bodies) in replace_bodies {
            for body in bodies {
                index_fact_body(
                    &fact_id,
                    &body,
                    None,
                    &mut facts_by_item,
                    &mut facts_involving,
                );
            }
        }

        let mut entity_records: BTreeMap<EntityId, Vec<usize>> = BTreeMap::new();
        let mut batch_entities: BTreeMap<BatchId, Vec<usize>> = BTreeMap::new();
        let mut parent = HashMap::new();
        for (i, record) in k.entities.iter().enumerate() {
            batch_entities
                .entry(record.batch.clone())
                .or_default()
                .push(i);
            for id in entity_record_ids(record) {
                entity_records.entry(id.clone()).or_default().push(i);
                parent.entry(id.clone()).or_insert(id);
            }
            if let EntityOp::Merge { from, into } = &record.op {
                union(&mut parent, from, into);
            }
        }
        for correction in k.records.iter().filter_map(|record| match record {
            Record::Correction(correction) => Some(correction),
            _ => None,
        }) {
            if let CorrectionOp::MergeEntity { from, into } = &correction.op {
                parent.entry(from.clone()).or_insert_with(|| from.clone());
                parent.entry(into.clone()).or_insert_with(|| into.clone());
                union(&mut parent, from, into);
            }
        }
        let mut grouped: HashMap<EntityId, Vec<EntityId>> = HashMap::new();
        let ids: Vec<_> = parent.keys().cloned().collect();
        for id in ids {
            let root = find(&mut parent, &id);
            grouped.entry(root).or_default().push(id);
        }
        let mut members = HashMap::new();
        let mut roots = HashMap::new();
        for group in grouped.into_values() {
            let label = group.iter().min().cloned().expect("class member");
            for id in &group {
                roots.insert(id.clone(), label.clone());
            }
            members.insert(label, group);
        }

        let batches = batch_order(k);
        let mut running_at = Vec::with_capacity(batches.len());
        let mut best: Option<DateTime<FixedOffset>> = None;
        for (at, batch) in &batches {
            best = Some(max_local(best, *at));
            if let Some(ids) = batch_assertions.get(batch) {
                for id in ids {
                    if let Some(assertion) = assertions.get(id).map(|i| &k.assertions[*i]) {
                        best = Some(max_local(best, assertion.at));
                    }
                }
            }
            running_at.push(best.unwrap_or(*at));
        }

        Self {
            assertions,
            by_subject,
            refs_to,
            replaces_of,
            facts,
            facts_by_item,
            facts_involving,
            events_for_fact,
            corrections,
            corrections_targeting,
            entity_corrections,
            entity_records,
            part_of_out,
            roots,
            members,
            batches,
            running_at,
            batch_assertions,
            batch_records,
            batch_entities,
            exclusions_for,
            retract_alias_for,
            notes_by_id: notes
                .iter()
                .enumerate()
                .map(|(i, note)| (note.id.clone(), i))
                .collect(),
        }
    }

    fn class(&self, id: &EntityId) -> Vec<EntityId> {
        self.roots
            .get(id)
            .and_then(|root| self.members.get(root).cloned())
            .unwrap_or_else(|| vec![id.clone()])
    }

    fn root_of(&self, id: &EntityId) -> EntityId {
        self.roots.get(id).cloned().unwrap_or_else(|| id.clone())
    }
}

#[derive(Default)]
struct Closure {
    assertions: BTreeSet<AssertionId>,
    facts: BTreeSet<FactId>,
    corrections: BTreeSet<FactId>,
    entities: BTreeSet<EntityId>,
    names: BTreeSet<EntityId>,
    endpoints: BTreeSet<EntityId>,
    excerpts: BTreeSet<EntityId>,
}

impl Closure {
    fn key(&self) -> ClosureKey {
        ClosureKey {
            assertions: self.assertions.iter().cloned().collect(),
            facts: self.facts.iter().cloned().collect(),
            corrections: self.corrections.iter().cloned().collect(),
            entities: self.entities.iter().cloned().collect(),
        }
    }
}

fn close(k: &Knowledge, index: &Index, seed: &RowSeed) -> Closure {
    let mut closure = Closure::default();
    let mut pending_assertions = seed.assertions.clone();
    // Decision records needed for replay, without pulling every other target's
    // facts. Expanding those targets is what made unrelated rows share one graph.
    let mut pending_decisions = Vec::new();
    let mut pending_facts = Vec::new();
    let mut pending_corrections = seed.corrections.clone();
    let mut pending_names = seed.names.clone();
    let mut pending_endpoints = seed.endpoints.clone();
    let mut pending_excerpts = seed.excerpts.clone();
    let owned_exclusion = seed.owners.iter().any(|key| key.starts_with("exclusion:"));

    loop {
        let mut progressed = false;
        while let Some(id) = pending_assertions.pop() {
            if !closure.assertions.insert(id.clone()) {
                continue;
            }
            progressed = true;
            let Some(assertion) = index.assertions.get(&id).map(|i| &k.assertions[*i]) else {
                continue;
            };
            pending_endpoints.extend(assertion_entities(assertion));
            if let Some(project) = &assertion.project {
                pending_names.push(project.clone());
            }
            for source in &assertion.sources {
                if let Some(fact) = &source.fact {
                    pending_facts.push(fact.clone());
                }
            }
            pending_assertions.extend(assertion.depends_on.iter().cloned());
            pending_assertions.extend(assertion.replaces.iter().cloned());
            if let AssertionBody::Supersedes { from, to } = &assertion.body {
                pending_assertions.push(from.clone());
                pending_assertions.push(to.clone());
            }
            if let AssertionBody::Event { fact, .. } = &assertion.body {
                pending_facts.push(fact.clone());
            }
            if let Some(refs) = index.refs_to.get(&id) {
                for referenced in refs {
                    if index.assertions.get(referenced).is_some_and(|i| {
                        matches!(k.assertions[*i].body, AssertionBody::Decision { .. })
                    }) {
                        pending_decisions.push(referenced.clone());
                    } else {
                        pending_assertions.push(referenced.clone());
                    }
                }
            }
            for pred in &assertion.replaces {
                if let Some(successors) = index.replaces_of.get(pred) {
                    pending_assertions.extend(successors.iter().cloned());
                }
            }
            if let AssertionBody::Decision {
                exclusion,
                targets,
                predecessor_heads,
                ..
            } = &assertion.body
            {
                if owned_exclusion {
                    pending_assertions.extend(targets.iter().cloned());
                }
                // Decision replay treats predecessor_heads as causal edges, so a
                // later decision on another target can still quarantine this one.
                pending_decisions.extend(predecessor_heads.iter().cloned());
                pending_decisions.extend(
                    targets
                        .iter()
                        .filter(|target| {
                            index.assertions.get(*target).is_some_and(|i| {
                                matches!(k.assertions[*i].body, AssertionBody::Decision { .. })
                            })
                        })
                        .cloned(),
                );
                // Concurrent decisions that share a target can contest every
                // sibling of that target, and later actions on those targets
                // can release an exclusion. Pull those decisions without
                // expanding the sibling assertions themselves.
                for target in targets {
                    if let Some(refs) = index.refs_to.get(target) {
                        for referenced in refs {
                            if index.assertions.get(referenced).is_some_and(|i| {
                                matches!(k.assertions[*i].body, AssertionBody::Decision { .. })
                            }) {
                                pending_decisions.push(referenced.clone());
                            }
                        }
                    }
                }
                if let Some(scope) = exclusion {
                    pending_names.extend(exclusion_entities(scope));
                    pending_endpoints.extend(exclusion_entities(scope));
                }
            }
            pull_matching_exclusions(
                k,
                index,
                assertion,
                &mut pending_decisions,
                &mut pending_corrections,
                &mut pending_names,
            );
        }
        while let Some(id) = pending_decisions.pop() {
            if closure.assertions.contains(&id) {
                continue;
            }
            pending_assertions.push(id);
            progressed = true;
        }
        while let Some(id) = pending_facts.pop() {
            if !closure.facts.insert(id.clone()) {
                continue;
            }
            progressed = true;
            if let Some(fact) = index.facts.get(&id).map(|i| match &k.records[*i] {
                Record::Fact(fact) => fact,
                _ => unreachable!("fact index"),
            }) {
                pending_names.extend(fact.body.entities());
                if let Some(speaker) = &fact.speaker {
                    pending_names.push(speaker.clone());
                }
                if let FactBody::Item { item, .. } = &fact.body {
                    pending_endpoints.push(item.clone());
                }
            }
            if let Some(corrections) = index.corrections_targeting.get(&id) {
                pending_corrections.extend(corrections.iter().cloned());
            }
            if let Some(events) = index.events_for_fact.get(&id) {
                pending_assertions.extend(events.iter().cloned());
            }
        }
        while let Some(id) = pending_corrections.pop() {
            if !closure.corrections.insert(id.clone()) {
                continue;
            }
            progressed = true;
            if let Some(corrections) = index.corrections_targeting.get(&id) {
                pending_corrections.extend(corrections.iter().cloned());
            }
            let Some(correction) = index.corrections.get(&id).map(|i| match &k.records[*i] {
                Record::Correction(correction) => correction,
                _ => unreachable!("correction index"),
            }) else {
                continue;
            };
            match &correction.op {
                CorrectionOp::Retract { fact } | CorrectionOp::Confirm { fact } => {
                    if index.facts.contains_key(fact) {
                        pending_facts.push(fact.clone());
                    } else {
                        pending_corrections.push(fact.clone());
                    }
                }
                CorrectionOp::Replace { fact, with, .. } => {
                    pending_facts.push(fact.clone());
                    pending_names.extend(with.entities());
                    if let FactBody::Item { item, .. } = with {
                        pending_endpoints.push(item.clone());
                    }
                }
                CorrectionOp::MergeWork { primary, secondary } => {
                    pending_facts.push(primary.clone());
                    pending_facts.push(secondary.clone());
                }
                CorrectionOp::MergeEntity { from, into } => {
                    pending_names.push(from.clone());
                    pending_names.push(into.clone());
                    pending_endpoints.push(from.clone());
                    pending_endpoints.push(into.clone());
                }
                CorrectionOp::ConfirmEntity { entity }
                | CorrectionOp::RetractEntity { entity }
                | CorrectionOp::RetractAlias { entity, .. } => {
                    pending_names.push(entity.clone());
                }
            }
        }
        while let Some(id) = pending_endpoints.pop() {
            for member in index.class(&id) {
                if !closure.endpoints.insert(member.clone()) {
                    continue;
                }
                progressed = true;
                pending_names.push(member.clone());
                if let Some(facts) = index.facts_by_item.get(&member) {
                    pending_facts.extend(facts.iter().cloned());
                }
                if let Some(edges) = index.part_of_out.get(&member) {
                    pending_assertions.extend(edges.iter().cloned());
                }
            }
        }
        while let Some(id) = pending_names.pop() {
            for member in index.class(&id) {
                if !closure.names.insert(member.clone()) {
                    continue;
                }
                progressed = true;
                closure.entities.insert(member.clone());
                if let Some(corrections) = index.entity_corrections.get(&member) {
                    pending_corrections.extend(corrections.iter().cloned());
                }
                if let Some(assertions) = index.by_subject.get(&member) {
                    for assertion_id in assertions {
                        if let Some(assertion) = index
                            .assertions
                            .get(assertion_id)
                            .map(|i| &k.assertions[*i])
                        {
                            if matches!(
                                assertion.body,
                                AssertionBody::Alias { .. } | AssertionBody::Subtype { .. }
                            ) {
                                pending_assertions.push(assertion_id.clone());
                            }
                        }
                    }
                }
                pull_alias_exclusions(
                    k,
                    index,
                    &member,
                    &mut pending_decisions,
                    &mut pending_corrections,
                );
            }
        }
        while let Some(id) = pending_excerpts.pop() {
            for member in index.class(&id) {
                if !closure.excerpts.insert(member.clone()) {
                    continue;
                }
                progressed = true;
                pending_names.push(member.clone());
                pending_endpoints.push(member.clone());
                if let Some(facts) = index.facts_involving.get(&member) {
                    pending_facts.extend(facts.iter().cloned());
                }
                pull_provenance_batches(
                    k,
                    index,
                    &member,
                    &mut pending_facts,
                    &mut pending_corrections,
                );
            }
        }
        if !progressed
            && pending_assertions.is_empty()
            && pending_decisions.is_empty()
            && pending_facts.is_empty()
            && pending_corrections.is_empty()
            && pending_names.is_empty()
            && pending_endpoints.is_empty()
            && pending_excerpts.is_empty()
        {
            break;
        }
    }
    closure
}

fn replay_group(
    k: &Knowledge,
    notes: &[Note],
    index: &Index,
    group: &Group,
    changed: &mut BTreeMap<String, DateTime<FixedOffset>>,
) {
    let mini_full = mini_knowledge(k, notes, index, &group.closure);
    let mini_notes = mini_notes(notes, index, &mini_full);
    let needed = needed_batches(k, index, &group.closure);
    let validity = validity_bounds(k, index, &group.closure);
    let class_plan = class_replay_plan(k, index, group);
    let mut completed = BTreeSet::new();
    let mut previous: BTreeMap<String, DisplayView> = BTreeMap::new();
    let mut prev_day = NaiveDate::MIN;
    for (step, (at, batch)) in index.batches.iter().enumerate() {
        let day = index.running_at[step].date_naive();
        let crosses = validity.iter().any(|bound| {
            (prev_day < *bound && *bound <= day) || (prev_day <= *bound && *bound < day)
        });
        prev_day = day;
        if !needed.contains(batch) && !crosses {
            continue;
        }
        // Keep skipped batches in the prefix so a later snapshot still sees
        // their facts, but do not rebuild a large alias neighbourhood when
        // this batch cannot change the owned registry rows.
        completed.insert(batch.clone());
        if let Some(plan) = &class_plan {
            if !crosses && !batch_can_change_class_rows(k, index, &group.closure, plan, batch) {
                continue;
            }
        }
        let mut prefix = knowledge_through(&mini_full, &completed);
        // The mini prefix may omit later unrelated batches, but projection_day
        // is the global running local date of the full prefix.
        prefix
            .batch_ends
            .insert(BatchId::new("b_~display_day"), index.running_at[step]);
        let (reg, st) = snapshot(&prefix, &mini_notes);
        let rows = build_entries_with_changes(&prefix, &mini_notes, &reg, &st, None);
        let mut current = BTreeMap::new();
        for row in rows {
            if !group.owners.contains(&row.key) {
                continue;
            }
            let view = display_view(&row);
            if previous.get(&row.key).is_some_and(|old| old != &view) {
                changed.insert(row.key.clone(), *at);
            }
            current.insert(row.key, view);
        }
        for key in previous.keys() {
            if group.owners.contains(key) && !current.contains_key(key) {
                changed.insert(key.clone(), *at);
            }
        }
        previous = current;
    }
}

struct ClassReplayPlan {
    members: BTreeSet<EntityId>,
    spellings: BTreeSet<String>,
    entity_rows: bool,
    item_project: bool,
    provenance_batches: BTreeSet<BatchId>,
    involved_facts: HashSet<FactId>,
}

fn class_replay_plan(k: &Knowledge, index: &Index, group: &Group) -> Option<ClassReplayPlan> {
    if group.owners.is_empty()
        || !group
            .owners
            .iter()
            .all(|key| key.starts_with("registry-alias:") || key.starts_with("entity:"))
    {
        return None;
    }
    let mut members = BTreeSet::new();
    for key in &group.owners {
        if let Some(rest) = key.strip_prefix("registry-alias:") {
            if let Some((id, _)) = rest.rsplit_once(':') {
                members.insert(EntityId::new(id));
            }
        } else if let Some(id) = key.strip_prefix("entity:") {
            members.insert(EntityId::new(id));
        }
    }
    for id in members.clone() {
        members.extend(index.class(&id));
    }
    // Lexical alias excerpts match the alias text, not the entity's primary
    // name. Ownership also lists primary names so merge-moved keys stay covered.
    let mut spellings = BTreeSet::new();
    let mut kinds = BTreeMap::new();
    let mut entity_rows = false;
    for id in &members {
        if let Some(records) = index.entity_records.get(id) {
            for i in records {
                match &k.entities[*i].op {
                    EntityOp::Create { kind, .. } => {
                        kinds.insert(id.clone(), *kind);
                        // Confirmed creates never produce an inferred-entity row, even
                        // though class ownership still lists the entity key.
                        if k.entities[*i].status == crate::records::Status::Unconfirmed {
                            entity_rows = true;
                        }
                    }
                    EntityOp::Alias { alias, .. } => {
                        spellings.insert(crate::text::fold(alias));
                    }
                    EntityOp::Merge { from, .. } => {
                        spellings.extend(recorded_class_names(k, index, from));
                    }
                }
            }
        }
        if let Some(corrections) = index.entity_corrections.get(id) {
            for correction_id in corrections {
                if let Some(i) = index.corrections.get(correction_id) {
                    if let Record::Correction(correction) = &k.records[*i] {
                        if let CorrectionOp::MergeEntity { from, .. } = &correction.op {
                            spellings.extend(recorded_class_names(k, index, from));
                        }
                    }
                }
            }
        }
    }
    let item_project = members
        .iter()
        .any(|id| kinds.get(id) != Some(&EntityKind::Project));
    let mut provenance_batches = BTreeSet::new();
    for id in &members {
        if let Some(records) = index.entity_records.get(id) {
            for i in records {
                provenance_batches.insert(k.entities[*i].batch.clone());
            }
        }
        if let Some(corrections) = index.entity_corrections.get(id) {
            for correction_id in corrections {
                if let Some(i) = index.corrections.get(correction_id) {
                    if let Record::Correction(correction) = &k.records[*i] {
                        provenance_batches.insert(correction.batch.clone());
                    }
                }
            }
        }
    }
    let mut involved_facts = HashSet::new();
    for id in &members {
        if let Some(facts) = index.facts_involving.get(id) {
            involved_facts.extend(facts.iter().cloned());
        }
    }
    Some(ClassReplayPlan {
        members,
        spellings,
        entity_rows,
        item_project,
        provenance_batches,
        involved_facts,
    })
}

fn batch_can_change_class_rows(
    k: &Knowledge,
    index: &Index,
    closure: &Closure,
    plan: &ClassReplayPlan,
    batch: &BatchId,
) -> bool {
    if plan.provenance_batches.contains(batch) {
        return true;
    }
    if let Some(ids) = index.batch_assertions.get(batch) {
        if ids.iter().any(|id| {
            closure.assertions.contains(id)
                && index.assertions.get(id).is_some_and(|i| {
                    decision_can_change_class_rows(k, index, closure, &k.assertions[*i], plan)
                })
        }) {
            return true;
        }
    }
    if let Some(records) = index.batch_entities.get(batch) {
        if records.iter().any(|i| {
            entity_record_ids(&k.entities[*i])
                .into_iter()
                .any(|id| plan.members.contains(&id))
        }) {
            return true;
        }
    }
    let Some(records) = index.batch_records.get(batch) else {
        return false;
    };
    for i in records {
        match &k.records[*i] {
            Record::Fact(fact) => {
                if fact_touches_class_display(plan, fact) {
                    return true;
                }
            }
            Record::Correction(correction) => {
                if correction_touches_class_display(k, index, plan, correction) {
                    return true;
                }
            }
        }
    }
    false
}

fn decision_can_change_class_rows(
    k: &Knowledge,
    index: &Index,
    closure: &Closure,
    assertion: &Assertion,
    plan: &ClassReplayPlan,
) -> bool {
    if assertion_can_change_class_rows(k, index, assertion, plan) {
        return true;
    }
    let AssertionBody::Decision { targets, .. } = &assertion.body else {
        return false;
    };
    // A decision about some other target can contest or release a decision
    // that governs an alias, subtype or exclusion of this class.
    targets.iter().any(|target| {
        index.refs_to.get(target).is_some_and(|refs| {
            refs.iter().any(|other_id| {
                closure.assertions.contains(other_id)
                    && index.assertions.get(other_id).is_some_and(|i| {
                        assertion_can_change_class_rows(k, index, &k.assertions[*i], plan)
                    })
            })
        })
    })
}

fn assertion_can_change_class_rows(
    k: &Knowledge,
    index: &Index,
    assertion: &Assertion,
    plan: &ClassReplayPlan,
) -> bool {
    match &assertion.body {
        AssertionBody::Alias { subject, .. } | AssertionBody::Subtype { subject, .. } => {
            plan.members.contains(subject)
        }
        AssertionBody::Decision {
            action,
            exclusion,
            targets,
            ..
        } => {
            if exclusion.as_ref().is_some_and(|scope| {
                exclusion_entities(scope)
                    .into_iter()
                    .any(|id| plan.members.contains(&id))
            }) {
                return true;
            }
            targets.iter().any(|target| {
                index.assertions.get(target).is_some_and(|i| {
                    let other = &k.assertions[*i];
                    match &other.body {
                        AssertionBody::Alias { subject, .. }
                        | AssertionBody::Subtype { subject, .. } => plan.members.contains(subject),
                        AssertionBody::Decision { .. }
                            if matches!(action, crate::assertions::DecisionAction::Reverse) =>
                        {
                            assertion_can_change_class_rows(k, index, other, plan)
                        }
                        _ => false,
                    }
                })
            })
        }
        _ => false,
    }
}

fn fact_touches_class_display(plan: &ClassReplayPlan, fact: &crate::records::Fact) -> bool {
    let involves = fact_involves_members(plan, &fact.id);
    if !involves {
        return false;
    }
    if plan.entity_rows || plan.item_project {
        return true;
    }
    quote_matches_alias(&fact.quote, &plan.spellings)
}

fn correction_touches_class_display(
    k: &Knowledge,
    index: &Index,
    plan: &ClassReplayPlan,
    correction: &Correction,
) -> bool {
    match &correction.op {
        CorrectionOp::MergeEntity { from, into } => {
            plan.members.contains(from) || plan.members.contains(into)
        }
        CorrectionOp::ConfirmEntity { entity }
        | CorrectionOp::RetractEntity { entity }
        | CorrectionOp::RetractAlias { entity, .. } => plan.members.contains(entity),
        CorrectionOp::Retract { fact }
        | CorrectionOp::Confirm { fact }
        | CorrectionOp::Replace { fact, .. } => {
            if index.corrections.contains_key(fact) {
                return index
                    .corrections
                    .get(fact)
                    .is_some_and(|i| match &k.records[*i] {
                        Record::Correction(target) => {
                            correction_touches_class_display(k, index, plan, target)
                        }
                        _ => false,
                    });
            }
            if plan.entity_rows || plan.item_project {
                return fact_involves_members(plan, fact)
                    || matches!(&correction.op, CorrectionOp::Replace { with, .. } if body_involves_members(plan, with));
            }
            let quote = index.facts.get(fact).and_then(|i| match &k.records[*i] {
                Record::Fact(fact) => Some(fact.quote.as_str()),
                _ => None,
            });
            (fact_involves_members(plan, fact)
                || matches!(&correction.op, CorrectionOp::Replace { with, .. } if body_involves_members(plan, with)))
                && quote.is_some_and(|quote| quote_matches_alias(quote, &plan.spellings))
        }
        CorrectionOp::MergeWork { primary, secondary } => {
            fact_involves_members(plan, primary)
                || fact_involves_members(plan, secondary)
        }
    }
}

fn fact_involves_members(plan: &ClassReplayPlan, fact: &FactId) -> bool {
    plan.involved_facts.contains(fact)
}

fn body_involves_members(plan: &ClassReplayPlan, body: &FactBody) -> bool {
    body.entities()
        .into_iter()
        .any(|id| plan.members.contains(&id))
}

fn recorded_class_names(k: &Knowledge, index: &Index, id: &EntityId) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(records) = index.entity_records.get(id) {
        for i in records {
            match &k.entities[*i].op {
                EntityOp::Create { name, .. } => names.push(crate::text::fold(name)),
                EntityOp::Alias { alias, .. } => names.push(crate::text::fold(alias)),
                EntityOp::Merge { .. } => {}
            }
        }
    }
    names
}

fn quote_matches_alias(quote: &str, spellings: &BTreeSet<String>) -> bool {
    let folded = crate::text::fold(quote);
    spellings
        .iter()
        .any(|spelling| crate::extract::appears(&folded, spelling))
}

fn sorted_positions<'a, I, Id>(ids: I, map: &BTreeMap<Id, usize>) -> Vec<usize>
where
    I: IntoIterator<Item = &'a Id>,
    Id: Ord + 'a,
{
    let mut positions: Vec<usize> = ids.into_iter().filter_map(|id| map.get(id).copied()).collect();
    positions.sort_unstable();
    positions.dedup();
    positions
}

fn needed_batches(k: &Knowledge, index: &Index, closure: &Closure) -> BTreeSet<BatchId> {
    let mut needed = BTreeSet::new();
    for i in sorted_positions(&closure.assertions, &index.assertions) {
        needed.insert(k.assertions[i].batch.clone());
    }
    for i in sorted_positions(&closure.facts, &index.facts) {
        if let Record::Fact(fact) = &k.records[i] {
            needed.insert(fact.batch.clone());
        }
    }
    for i in sorted_positions(&closure.corrections, &index.corrections) {
        if let Record::Correction(correction) = &k.records[i] {
            needed.insert(correction.batch.clone());
        }
    }
    for id in closure.entities.iter().chain(closure.names.iter()) {
        if let Some(records) = index.entity_records.get(id) {
            for i in records {
                needed.insert(k.entities[*i].batch.clone());
            }
        }
    }
    needed
}

fn validity_bounds(k: &Knowledge, index: &Index, closure: &Closure) -> Vec<NaiveDate> {
    let mut bounds = Vec::new();
    for i in sorted_positions(&closure.assertions, &index.assertions) {
        let assertion = &k.assertions[i];
        if let Some(from) = assertion.valid_from {
            bounds.push(from);
        }
        if let Some(until) = assertion.valid_until {
            if let Some(next) = until.succ_opt() {
                bounds.push(next);
            }
        }
    }
    bounds
}

fn mini_knowledge(k: &Knowledge, notes: &[Note], index: &Index, closure: &Closure) -> Knowledge {
    let mut mini = Knowledge {
        scoped_identity: k.scoped_identity,
        ..Default::default()
    };
    let mut entity_positions = BTreeSet::new();
    for id in closure.entities.iter().chain(closure.names.iter()) {
        if let Some(records) = index.entity_records.get(id) {
            entity_positions.extend(records.iter().copied());
        }
    }
    mini.entities = entity_positions
        .into_iter()
        .map(|i| k.entities[i].clone())
        .collect();
    let mut record_positions = sorted_positions(&closure.facts, &index.facts);
    record_positions.extend(sorted_positions(&closure.corrections, &index.corrections));
    record_positions.sort_unstable();
    mini.records = record_positions
        .into_iter()
        .map(|i| k.records[i].clone())
        .collect();
    mini.assertions = sorted_positions(&closure.assertions, &index.assertions)
        .into_iter()
        .map(|i| k.assertions[i].clone())
        .collect();
    // Display replay does not read filed lines; keeping them would copy the
    // whole filing log into every neighbourhood.
    mini.filed = Vec::new();
    let mut cited = BTreeSet::new();
    for record in &mini.records {
        if let Record::Fact(fact) = record {
            cited.insert(fact.note.clone());
        }
        if let Record::Correction(correction) = record {
            if let crate::records::CorrectionSource::Model { note, .. } = &correction.source {
                cited.insert(note.clone());
            }
        }
    }
    for assertion in &mini.assertions {
        if let Some(note) = &assertion.generated_from {
            cited.insert(note.clone());
        }
        for source in &assertion.sources {
            cited.insert(source.note.clone());
        }
    }
    for id in &cited {
        if let Some(at) = k.captured.get(id) {
            mini.captured.insert(id.clone(), *at);
        } else if let Some(i) = index.notes_by_id.get(id) {
            mini.captured.insert(id.clone(), notes[*i].captured_at);
        }
    }
    let mut batches = BTreeSet::new();
    for record in &mini.entities {
        batches.insert(record.batch.clone());
    }
    for record in &mini.records {
        match record {
            Record::Fact(fact) => {
                batches.insert(fact.batch.clone());
            }
            Record::Correction(correction) => {
                batches.insert(correction.batch.clone());
            }
        }
    }
    for assertion in &mini.assertions {
        batches.insert(assertion.batch.clone());
    }
    for batch in batches {
        if let Some(at) = k.batch_ends.get(&batch) {
            mini.batch_ends.insert(batch, *at);
        }
    }
    mini
}

/// Neighbourhood used to compare item projects around one identity merge.
pub(crate) struct MergeScope<'a> {
    k: &'a Knowledge,
    notes: &'a [Note],
    index: Index,
    cached: RefCell<Option<MergeMini>>,
}

struct MergeMini {
    from: EntityId,
    into: EntityId,
    knowledge: Knowledge,
    notes: Vec<Note>,
}

impl<'a> MergeScope<'a> {
    pub(crate) fn new(k: &'a Knowledge, notes: &'a [Note]) -> Self {
        Self {
            k,
            notes,
            index: Index::build(k, notes),
            cached: RefCell::new(None),
        }
    }

    pub(crate) fn before(
        &self,
        correction: &Correction,
        from: &EntityId,
        into: &EntityId,
    ) -> (Knowledge, Vec<Note>) {
        let (mini, notes) = self.mini(from, into);
        (knowledge_before(&mini, correction), notes)
    }

    pub(crate) fn after(
        &self,
        correction: &Correction,
        from: &EntityId,
        into: &EntityId,
    ) -> (Knowledge, Vec<Note>) {
        let (mini, notes) = self.mini(from, into);
        (knowledge_after_merge(&mini, correction), notes)
    }

    fn mini(&self, from: &EntityId, into: &EntityId) -> (Knowledge, Vec<Note>) {
        if let Some(cached) = self.cached.borrow().as_ref() {
            if cached.from == *from && cached.into == *into {
                return (cached.knowledge.clone(), cached.notes.clone());
            }
        }
        let seed = RowSeed {
            owners: BTreeSet::new(),
            assertions: vec![],
            names: vec![from.clone(), into.clone()],
            endpoints: vec![from.clone(), into.clone()],
            excerpts: vec![from.clone(), into.clone()],
            corrections: vec![],
        };
        let closure = close(self.k, &self.index, &seed);
        let mut mini = mini_knowledge(self.k, self.notes, &self.index, &closure);
        // knowledge_before keeps every batch end, so projection_day stays global.
        mini.batch_ends = self.k.batch_ends.clone();
        let notes = mini_notes(self.notes, &self.index, &mini);
        *self.cached.borrow_mut() = Some(MergeMini {
            from: from.clone(),
            into: into.clone(),
            knowledge: mini.clone(),
            notes: notes.clone(),
        });
        (mini, notes)
    }
}

fn mini_notes(notes: &[Note], index: &Index, mini: &Knowledge) -> Vec<Note> {
    let mut positions: Vec<usize> = mini
        .captured
        .keys()
        .filter_map(|id| index.notes_by_id.get(id).copied())
        .collect();
    positions.sort_unstable();
    positions.into_iter().map(|i| notes[i].clone()).collect()
}

fn row_seeds(k: &Knowledge, index: &Index) -> Vec<RowSeed> {
    let mut rows = Vec::new();
    for assertion in &k.assertions {
        if matches!(
            assertion.body,
            AssertionBody::Decision { .. } | AssertionBody::Event { .. }
        ) {
            if let AssertionBody::Decision {
                exclusion: Some(_), ..
            } = &assertion.body
            {
                rows.push(RowSeed {
                    owners: BTreeSet::from([format!("exclusion:{}", assertion.id)]),
                    assertions: vec![assertion.id.clone()],
                    names: vec![],
                    endpoints: vec![],
                    excerpts: vec![],
                    corrections: vec![],
                });
            }
            continue;
        }
        rows.push(RowSeed {
            owners: BTreeSet::from([format!("assertion:{}", assertion.id)]),
            assertions: vec![assertion.id.clone()],
            names: vec![],
            endpoints: vec![],
            excerpts: vec![],
            corrections: vec![],
        });
    }
    for record in &k.records {
        if let Record::Correction(correction) = record {
            if let CorrectionOp::RetractAlias {
                entity,
                exclude: true,
                ..
            } = &correction.op
            {
                rows.push(RowSeed {
                    owners: BTreeSet::from([format!("exclusion:{}", correction.id)]),
                    assertions: vec![],
                    names: vec![entity.clone()],
                    endpoints: vec![],
                    excerpts: vec![entity.clone()],
                    corrections: vec![correction.id.clone()],
                });
            }
        }
    }

    // Merge chains move every spelling in a class onto whichever identity is
    // currently canonical, so ownership is by class rather than by the raw id
    // that first recorded the name.
    let mut class_rows: BTreeMap<EntityId, RowSeed> = BTreeMap::new();
    let mut class_spellings: BTreeMap<EntityId, BTreeSet<String>> = BTreeMap::new();
    for record in &k.entities {
        match &record.op {
            EntityOp::Create { id, name, .. } => {
                let root = class_root(index, id);
                class_spellings
                    .entry(root.clone())
                    .or_default()
                    .insert(crate::text::fold(name));
                if record.status == crate::records::Status::Unconfirmed {
                    let seed = class_seed(&mut class_rows, root, id);
                    seed.owners.insert(format!("entity:{id}"));
                }
            }
            EntityOp::Alias { id, alias } => {
                let root = class_root(index, id);
                class_spellings
                    .entry(root.clone())
                    .or_default()
                    .insert(crate::text::fold(alias));
                class_seed(&mut class_rows, root, id);
            }
            EntityOp::Merge { from, into } => {
                class_seed(&mut class_rows, class_root(index, into), into);
                class_seed(&mut class_rows, class_root(index, from), from);
            }
        }
    }
    for record in &k.records {
        if let Record::Correction(correction) = record {
            if let CorrectionOp::MergeEntity { from, into } = &correction.op {
                class_seed(&mut class_rows, class_root(index, into), into);
                class_seed(&mut class_rows, class_root(index, from), from);
            }
        }
    }
    for (root, seed) in &mut class_rows {
        let members = index.class(root);
        if let Some(spellings) = class_spellings.get(root) {
            for member in &members {
                for spelling in spellings {
                    seed.owners
                        .insert(format!("registry-alias:{member}:{spelling}"));
                }
                seed.owners.insert(format!("entity:{member}"));
            }
        } else {
            for member in members {
                seed.owners.insert(format!("entity:{member}"));
            }
        }
    }
    rows.extend(class_rows.into_values());
    rows
}

fn class_seed<'a>(
    class_rows: &'a mut BTreeMap<EntityId, RowSeed>,
    root: EntityId,
    id: &EntityId,
) -> &'a mut RowSeed {
    class_rows.entry(root).or_insert_with(|| RowSeed {
        owners: BTreeSet::new(),
        assertions: vec![],
        names: vec![id.clone()],
        endpoints: vec![id.clone()],
        excerpts: vec![id.clone()],
        corrections: vec![],
    })
}

fn class_root(index: &Index, id: &EntityId) -> EntityId {
    index.root_of(id)
}

fn pull_matching_exclusions(
    k: &Knowledge,
    index: &Index,
    assertion: &Assertion,
    pending_decisions: &mut Vec<AssertionId>,
    pending_corrections: &mut Vec<FactId>,
    pending_names: &mut Vec<EntityId>,
) {
    let subjects: BTreeSet<_> = assertion_entities(assertion)
        .into_iter()
        .flat_map(|id| index.class(&id))
        .collect();
    for subject in &subjects {
        if let Some(ids) = index.exclusions_for.get(subject) {
            for id in ids {
                pending_decisions.push(id.clone());
                if let Some(other) = index.assertions.get(id).map(|i| &k.assertions[*i]) {
                    if let AssertionBody::Decision {
                        exclusion: Some(scope),
                        ..
                    } = &other.body
                    {
                        pending_names.extend(exclusion_entities(scope));
                    }
                }
            }
        }
        if let Some(ids) = index.retract_alias_for.get(subject) {
            for id in ids {
                if let Some(correction) =
                    index
                        .corrections
                        .get(id)
                        .and_then(|i| match &k.records[*i] {
                            Record::Correction(correction) => Some(correction),
                            _ => None,
                        })
                {
                    if matches!(
                        correction.op,
                        CorrectionOp::RetractAlias { exclude: true, .. }
                    ) {
                        pending_corrections.push(id.clone());
                        pending_names.push(subject.clone());
                    }
                }
            }
        }
    }
}

fn pull_alias_exclusions(
    k: &Knowledge,
    index: &Index,
    entity: &EntityId,
    pending_decisions: &mut Vec<AssertionId>,
    pending_corrections: &mut Vec<FactId>,
) {
    if let Some(ids) = index.exclusions_for.get(entity) {
        for id in ids {
            if let Some(assertion) = index.assertions.get(id).map(|i| &k.assertions[*i]) {
                if let AssertionBody::Decision {
                    exclusion: Some(MemoryExclusion::Belief(scope)),
                    ..
                } = &assertion.body
                {
                    if matches!(
                        &scope.belief,
                        BeliefKey::Alias { subject, .. } if subject == entity
                    ) {
                        pending_decisions.push(id.clone());
                    }
                }
            }
        }
    }
    if let Some(ids) = index.retract_alias_for.get(entity) {
        pending_corrections.extend(ids.iter().cloned());
    }
}

fn pull_provenance_batches(
    k: &Knowledge,
    index: &Index,
    entity: &EntityId,
    pending_facts: &mut Vec<FactId>,
    pending_corrections: &mut Vec<FactId>,
) {
    let mut batches = BTreeSet::new();
    if let Some(records) = index.entity_records.get(entity) {
        for i in records {
            batches.insert(k.entities[*i].batch.clone());
        }
    }
    if let Some(corrections) = index.entity_corrections.get(entity) {
        for id in corrections {
            if let Some(i) = index.corrections.get(id) {
                if let Record::Correction(correction) = &k.records[*i] {
                    batches.insert(correction.batch.clone());
                }
            }
        }
    }
    for batch in batches {
        if let Some(records) = index.batch_records.get(&batch) {
            for i in records {
                match &k.records[*i] {
                    Record::Fact(fact) => pending_facts.push(fact.id.clone()),
                    Record::Correction(correction) => {
                        pending_corrections.push(correction.id.clone())
                    }
                }
            }
        }
    }
}

fn assertion_entities(assertion: &Assertion) -> Vec<EntityId> {
    match &assertion.body {
        AssertionBody::Alias { subject, .. }
        | AssertionBody::Subtype { subject, .. }
        | AssertionBody::Preference { subject, .. } => vec![subject.clone()],
        AssertionBody::PartOf { from, to }
        | AssertionBody::RelatedTo { from, to }
        | AssertionBody::DependsOn { from, to } => vec![from.clone(), to.clone()],
        AssertionBody::BlockedBy { from, to, .. } => {
            let mut ids = vec![from.clone()];
            ids.extend(to.iter().cloned());
            ids
        }
        AssertionBody::Decision {
            exclusion: Some(scope),
            ..
        } => exclusion_entities(scope),
        _ => vec![],
    }
}

fn assertion_refs(assertion: &Assertion) -> Vec<AssertionId> {
    let mut refs = assertion.depends_on.clone();
    refs.extend(assertion.replaces.iter().cloned());
    match &assertion.body {
        AssertionBody::Supersedes { from, to } => {
            refs.push(from.clone());
            refs.push(to.clone());
        }
        AssertionBody::Decision {
            targets,
            predecessor_heads,
            ..
        } => {
            refs.extend(targets.iter().cloned());
            refs.extend(predecessor_heads.iter().cloned());
        }
        _ => {}
    }
    refs
}

fn exclusion_entities(scope: &MemoryExclusion) -> Vec<EntityId> {
    match scope {
        MemoryExclusion::Edge(scope) => {
            vec![scope.project.clone(), scope.from.clone(), scope.to.clone()]
        }
        MemoryExclusion::Belief(scope) => {
            let mut ids = scope.project.iter().cloned().collect::<Vec<_>>();
            match &scope.belief {
                BeliefKey::Alias { subject, .. }
                | BeliefKey::Subtype { subject, .. }
                | BeliefKey::Preference { subject, .. } => ids.push(subject.clone()),
                BeliefKey::Relationship { from, to, .. } => {
                    ids.push(from.clone());
                    ids.extend(to.iter().cloned());
                }
                BeliefKey::Supersedes { .. } => {}
            }
            ids
        }
    }
}

fn entity_record_ids(record: &EntityRecord) -> Vec<EntityId> {
    match &record.op {
        EntityOp::Create { id, .. } | EntityOp::Alias { id, .. } => vec![id.clone()],
        EntityOp::Merge { from, into } => vec![from.clone(), into.clone()],
    }
}

fn index_fact_body(
    fact_id: &FactId,
    body: &FactBody,
    speaker: Option<&EntityId>,
    facts_by_item: &mut BTreeMap<EntityId, Vec<FactId>>,
    facts_involving: &mut BTreeMap<EntityId, Vec<FactId>>,
) {
    if let FactBody::Item { item, .. } = body {
        facts_by_item
            .entry(item.clone())
            .or_default()
            .push(fact_id.clone());
    }
    for id in body.entities().into_iter().chain(speaker.cloned()) {
        facts_involving.entry(id).or_default().push(fact_id.clone());
    }
}

fn batch_order(k: &Knowledge) -> Vec<(DateTime<FixedOffset>, BatchId)> {
    let record_batch = |record: &Record| match record {
        Record::Fact(fact) => fact.batch.clone(),
        Record::Correction(correction) => correction.batch.clone(),
    };
    let record_at = |record: &Record| match record {
        Record::Fact(fact) => fact.at,
        Record::Correction(correction) => correction.at,
    };
    let mut batch_times = k.batch_ends.clone();
    for record in &k.records {
        batch_times
            .entry(record_batch(record))
            .or_insert_with(|| record_at(record));
    }
    for assertion in &k.assertions {
        batch_times
            .entry(assertion.batch.clone())
            .or_insert(assertion.at);
    }
    let mut batches: Vec<_> = batch_times
        .into_iter()
        .map(|(batch, at)| (at, batch))
        .collect();
    batches.sort_by(|a, b| (a.0, a.1.as_str()).cmp(&(b.0, b.1.as_str())));
    batches
}

fn max_local(
    current: Option<DateTime<FixedOffset>>,
    candidate: DateTime<FixedOffset>,
) -> DateTime<FixedOffset> {
    match current {
        Some(best) if best.date_naive() > candidate.date_naive() => best,
        Some(best) if best.date_naive() == candidate.date_naive() && best >= candidate => best,
        _ => candidate,
    }
}

fn find(parent: &mut HashMap<EntityId, EntityId>, id: &EntityId) -> EntityId {
    let mut current = id.clone();
    loop {
        let next = parent
            .get(&current)
            .cloned()
            .unwrap_or_else(|| current.clone());
        if next == current {
            parent
                .entry(current.clone())
                .or_insert_with(|| current.clone());
            return current;
        }
        current = next;
    }
}

fn union(parent: &mut HashMap<EntityId, EntityId>, a: &EntityId, b: &EntityId) {
    parent.entry(a.clone()).or_insert_with(|| a.clone());
    parent.entry(b.clone()).or_insert_with(|| b.clone());
    let ra = find(parent, a);
    let rb = find(parent, b);
    if ra != rb {
        parent.insert(ra, rb);
    }
}
