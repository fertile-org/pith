mod common;

use chrono::{DateTime, FixedOffset, NaiveDate};
use common::*;
use pith_core::{
    ask::{self, Mode, QueryPlan},
    config::Config,
    feedback::{self, DecisionRequest},
    filer,
    ids::{EntityId, FactId},
    inbox::Note,
    memory::{self, Memory},
    questions::{self, AnswerOption},
    records::{FactBody, ItemOp, ItemStatus},
    views,
};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;

fn at(text: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(text).unwrap()
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

fn format_two(kb: &pith_core::kb::Kb) {
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
}

fn current_plan(entity: &str) -> QueryPlan {
    QueryPlan {
        entities: vec![entity.into()],
        types: vec!["item".into()],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        mode: Mode::Current,
        terms: vec![],
    }
}

fn retrieve(kb: &pith_core::kb::Kb, plan: &QueryPlan) -> ask::Bundle {
    let (memory, idx) = memory::consistent(kb).unwrap();
    memory.retrieve(&idx, plan, 8_000).unwrap()
}

fn item_of(memory: &Memory, note: &Note) -> EntityId {
    memory
        .st
        .facts
        .values()
        .find(|fact| fact.note == note.id)
        .and_then(|fact| match &fact.body {
            FactBody::Item { item, .. } => Some(item.clone()),
            _ => None,
        })
        .expect("item fact")
}

fn plan_fact(memory: &Memory, note: &Note) -> FactId {
    memory
        .k
        .assertions
        .iter()
        .find_map(|assertion| match &assertion.body {
            pith_core::assertions::AssertionBody::Event {
                fact,
                role: pith_core::assertions::EventRole::Planned,
                ..
            } if memory
                .st
                .facts
                .get(fact)
                .is_some_and(|stored| stored.note == note.id) =>
            {
                Some(fact.clone())
            }
            _ => None,
        })
        .expect("planned fact")
}

fn page(kb: &pith_core::kb::Kb, id: &EntityId) -> String {
    let slug = views::slug(id);
    std::fs::read_to_string(kb.root.join("state/items").join(format!("{slug}.md"))).unwrap()
}

fn file_item(
    kb: &pith_core::kb::Kb,
    rec: &Path,
    text: &str,
    when: DateTime<FixedOffset>,
    fact: serde_json::Value,
) -> Note {
    let note = add(kb, text, when);
    personal_file(kb, rec, &note, vec![fact]);
    note
}

fn personal_file(kb: &pith_core::kb::Kb, rec: &Path, note: &Note, facts: Vec<serde_json::Value>) {
    common::personal::file_note(kb, rec, note, facts);
}

fn seed_blocked_with_plan() -> (tempfile::TempDir, pith_core::kb::Kb, EntityId, Note, Note) {
    let (dir, kb) = setup();
    format_two(&kb);
    let created = file_item(
        &kb,
        &dir.path().join("create"),
        "Alpha: Payment retry is open.",
        at("2026-12-20T10:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Payment retry", "project": "Alpha",
            "to_status": "open", "quote": "Payment retry is open."
        }),
    );
    let blocked = file_item(
        &kb,
        &dir.path().join("block"),
        "Alpha: Payment retry is stopped by review.",
        at("2026-12-22T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "blocked", "quote": "Payment retry is stopped by review.",
            "event": { "role": "observed", "basis": "explicit", "when": "2026-12-22",
                "date_text": "2026-12-22", "reason": "stopped by review" }
        }),
    );
    let planned = file_item(
        &kb,
        &dir.path().join("plan"),
        "Alpha: Payment retry will restart on 2027-01-01 after approval.",
        at("2026-12-22T11:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": "Payment retry will restart on 2027-01-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-01",
                "date_text": "2027-01-01", "condition": "after approval"
            }
        }),
    );
    let memory = Memory::load(&kb).unwrap();
    let item = item_of(&memory, &created);
    assert_eq!(memory.st.items[&item].status, ItemStatus::Blocked);
    assert!(
        memory.k.assertions.iter().any(|assertion| matches!(
            &assertion.body,
            pith_core::assertions::AssertionBody::Event {
                role: pith_core::assertions::EventRole::Planned,
                condition: Some(condition),
                ..
            } if condition == "after approval"
        )),
        "fixture must store the planned restart: {:?}",
        memory.k.assertions
    );
    (dir, kb, item, blocked, planned)
}

fn plan_visible(bundle: &ask::Bundle, quote: &str) -> bool {
    bundle.items.iter().any(|item| {
        item.quote.as_deref() == Some(quote)
            && item.text.contains("planned")
            && item.text.contains("2027-01-01")
            && item.text.contains("after approval")
    })
}

#[test]
fn current_ask_includes_live_pending_plan_without_changing_blocked_row() {
    let (_dir, kb, item, _blocked, planned) = seed_blocked_with_plan();
    let quote = "Payment retry will restart on 2027-01-01 after approval.";
    for date in [
        "2026-12-23T10:00:00+07:00",
        "2027-01-01T10:00:00+07:00",
        "2027-01-02T10:00:00+07:00",
    ] {
        let bundle = retrieve(&kb, &current_plan("Payment retry"));
        let row = bundle
            .items
            .iter()
            .find(|row| row.id == format!("row:{item}"))
            .unwrap_or_else(|| panic!("{date}: {bundle:?}"));
        assert_eq!(
            row.fields.as_ref().unwrap()["status"],
            json!(ItemStatus::Blocked),
            "{date}"
        );
        assert!(
            !row.facts.iter().any(|id| {
                Memory::load(&kb)
                    .unwrap()
                    .st
                    .facts
                    .get(id)
                    .is_some_and(|fact| {
                        matches!(
                            &fact.body,
                            FactBody::Item {
                                op: ItemOp::Status,
                                to_status: Some(ItemStatus::InProgress),
                                ..
                            }
                        )
                    })
            }),
            "{date}: plan must not support the status row"
        );
        assert!(plan_visible(&bundle, quote), "{date}: {bundle:?}");
        let _ = planned;
    }

    let mut decisions = current_plan("Payment retry");
    decisions.types = vec!["decision".into()];
    assert!(
        !plan_visible(&retrieve(&kb, &decisions), quote),
        "types filter must hide item plans"
    );

    let mut later = current_plan("Payment retry");
    later.from = Some(day("2027-01-02"));
    assert!(
        !plan_visible(&retrieve(&kb, &later), quote),
        "from filter must hide an earlier plan"
    );

    let mut earlier = current_plan("Payment retry");
    earlier.to = Some(day("2026-12-31"));
    assert!(
        !plan_visible(&retrieve(&kb, &earlier), quote),
        "to filter must hide a later plan"
    );

    let mut known = current_plan("Payment retry");
    known.effective_on = Some(day("2026-12-23"));
    assert!(
        !plan_visible(&retrieve(&kb, &known), quote),
        "effective_on before the plan date must hide the plan"
    );

    let tiny = {
        let (memory, idx) = memory::consistent(&kb).unwrap();
        memory
            .retrieve(&idx, &current_plan("Payment retry"), 1)
            .unwrap()
    };
    assert!(
        tiny.truncated.is_some()
            || tiny.items.len() < retrieve(&kb, &current_plan("Payment retry")).items.len()
    );
}

#[test]
fn current_ask_hides_retracted_undone_overtaken_and_other_project_plans() {
    let (dir, kb, item, _blocked, planned) = seed_blocked_with_plan();
    let quote = "Payment retry will restart on 2027-01-01 after approval.";
    assert!(plan_visible(
        &retrieve(&kb, &current_plan("Payment retry")),
        quote
    ));

    file_item(
        &kb,
        &dir.path().join("other"),
        "Beta: Gift cards will restart on 2027-01-01 after approval.",
        at("2026-12-22T12:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Gift cards", "project": "Beta",
            "to_status": "blocked",
            "quote": "Gift cards will restart on 2027-01-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-01",
                "date_text": "2027-01-01", "condition": "after approval"
            }
        }),
    );
    let alpha = retrieve(&kb, &current_plan("Payment retry"));
    assert!(plan_visible(&alpha, quote), "{alpha:?}");
    assert!(
        !alpha.items.iter().any(|item| item.quote.as_deref()
            == Some("Gift cards will restart on 2027-01-01 after approval.")),
        "other project plan leaked: {alpha:?}"
    );

    let memory = Memory::load(&kb).unwrap();
    let plan_id = plan_fact(&memory, &planned);
    let retract = add(
        &kb,
        "Retract the planned restart for Payment retry.",
        at("2026-12-23T09:00:00+07:00"),
    );
    let reply = json!({"notes":[{
        "note": retract.id, "no_facts": false, "facts": [],
        "corrections": [{
            "op": "retract", "fact": plan_id, "quote": "Retract the planned restart for Payment retry."
        }]
    }]});
    file(
        &kb,
        &dir.path().join("retract"),
        &[retract],
        reply,
        at("2026-12-23T09:00:00+07:00"),
    );
    assert!(
        !plan_visible(&retrieve(&kb, &current_plan("Payment retry")), quote),
        "retracted plan must not appear"
    );

    let (_dir2, kb2, _item2, _blocked2, planned2) = seed_blocked_with_plan();
    let batch = Memory::load(&kb2)
        .unwrap()
        .st
        .facts
        .values()
        .find(|fact| fact.note == planned2.id)
        .unwrap()
        .batch
        .clone();
    questions::undo_batch(&kb2, &batch, at("2026-12-23T09:30:00+07:00")).unwrap();
    assert!(
        !plan_visible(&retrieve(&kb2, &current_plan("Payment retry")), quote),
        "undone plan must not appear"
    );

    let (dir3, kb3, item3, _blocked3, _planned3) = seed_blocked_with_plan();
    file_item(
        &kb3,
        &dir3.path().join("resume"),
        "Payment retry resumed on 2027-01-03.",
        at("2027-01-03T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress", "quote": "Payment retry resumed on 2027-01-03.",
            "event": {
                "role": "observed", "basis": "explicit", "when": "2027-01-03",
                "date_text": "2027-01-03"
            }
        }),
    );
    let after = retrieve(&kb3, &current_plan("Payment retry"));
    let row = after
        .items
        .iter()
        .find(|row| row.id == format!("row:{item3}"))
        .unwrap();
    assert_eq!(
        row.fields.as_ref().unwrap()["status"],
        json!(ItemStatus::InProgress)
    );
    assert!(
        !plan_visible(&after, quote),
        "overtaken plan must not be presented as pending: {after:?}"
    );
    let _ = item;
}

#[test]
fn item_page_shows_live_plan_section_and_matches_rebuild() {
    let (dir, kb, item, _blocked, planned) = seed_blocked_with_plan();
    let before = page(&kb, &item);
    assert!(before.contains("- Status: blocked"), "{before}");
    assert!(before.contains("- Since: 2026-12-22"), "{before}");
    let quote = "Payment retry will restart on 2027-01-01 after approval.";
    assert!(before.contains("## Plans"), "{before}");
    assert!(before.contains("2027-01-01"), "{before}");
    assert!(before.contains("after approval"), "{before}");
    assert!(before.contains(quote), "{before}");
    assert!(before.contains("inbox/"), "{before}");

    let incremental = page(&kb, &item);
    filer::rebuild(&kb).unwrap();
    assert_eq!(page(&kb, &item), incremental);

    let only_plan = file_item(
        &kb,
        &dir.path().join("second-plan"),
        "Payment retry is also planned for a check-in on 2027-01-08 after approval.",
        at("2026-12-23T10:00:00+07:00"),
        json!({
            "type": "item", "op": "plan", "item": "Payment retry", "project": "Alpha",
            "quote": "Payment retry is also planned for a check-in on 2027-01-08 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-08",
                "date_text": "2027-01-08", "condition": "after approval"
            }
        }),
    );
    let changed = page(&kb, &item);
    assert_ne!(
        changed, incremental,
        "page must rewrite when only the plan changes"
    );
    assert!(changed.contains("2027-01-08"), "{changed}");
    assert!(changed.contains("- Status: blocked"), "{changed}");
    assert!(changed.contains("- Since: 2026-12-22"), "{changed}");
    filer::rebuild(&kb).unwrap();
    assert_eq!(page(&kb, &item), changed);
    let _ = (planned, only_plan);
}

#[test]
fn item_page_hides_retracted_undone_overtaken_and_other_project_plans() {
    let (dir, kb, item, _blocked, planned) = seed_blocked_with_plan();
    let quote = "Payment retry will restart on 2027-01-01 after approval.";
    file_item(
        &kb,
        &dir.path().join("other"),
        "Beta: Gift cards are blocked.",
        at("2026-12-22T12:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Gift cards", "project": "Beta",
            "to_status": "blocked", "quote": "Gift cards are blocked."
        }),
    );
    let memory = Memory::load(&kb).unwrap();
    let gift_id = memory
        .st
        .items
        .keys()
        .find(|id| {
            memory
                .reg
                .get(id)
                .is_some_and(|entity| entity.name == "Gift cards")
        })
        .cloned()
        .unwrap();
    assert!(
        page(&kb, &item).contains(quote),
        "live plan must appear before retraction: {}",
        page(&kb, &item)
    );
    let gift_page = page(&kb, &gift_id);
    assert!(!gift_page.contains(quote), "{gift_page}");
    assert!(
        !page(&kb, &item).contains("Gift cards"),
        "{}",
        page(&kb, &item)
    );

    let plan_id = plan_fact(&Memory::load(&kb).unwrap(), &planned);
    let retract = add(
        &kb,
        "Retract the planned restart for Payment retry.",
        at("2026-12-23T09:00:00+07:00"),
    );
    let reply = json!({"notes":[{
        "note": retract.id, "no_facts": false, "facts": [],
        "corrections": [{
            "op": "retract", "fact": plan_id, "quote": "Retract the planned restart for Payment retry."
        }]
    }]});
    file(
        &kb,
        &dir.path().join("retract"),
        &[retract],
        reply,
        at("2026-12-23T09:00:00+07:00"),
    );
    let retracted = page(&kb, &item);
    assert!(
        !retracted.contains(quote),
        "retracted plan must leave the page: {retracted}"
    );

    let (_dir2, kb2, item2, _blocked2, planned2) = seed_blocked_with_plan();
    assert!(
        page(&kb2, &item2).contains(quote),
        "live plan must appear before undo: {}",
        page(&kb2, &item2)
    );
    let batch = Memory::load(&kb2)
        .unwrap()
        .st
        .facts
        .values()
        .find(|fact| fact.note == planned2.id)
        .unwrap()
        .batch
        .clone();
    questions::undo_batch(&kb2, &batch, at("2026-12-23T09:30:00+07:00")).unwrap();
    let undone = page(&kb2, &item2);
    assert!(
        !undone.contains(quote),
        "undone plan must leave the page: {undone}"
    );

    let (dir3, kb3, item3, _blocked3, _planned3) = seed_blocked_with_plan();
    file_item(
        &kb3,
        &dir3.path().join("resume"),
        "Payment retry resumed on 2027-01-03.",
        at("2027-01-03T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress", "quote": "Payment retry resumed on 2027-01-03.",
            "event": {
                "role": "observed", "basis": "explicit", "when": "2027-01-03",
                "date_text": "2027-01-03"
            }
        }),
    );
    let overtaken = page(&kb3, &item3);
    assert!(overtaken.contains("- Status: in_progress"), "{overtaken}");
    assert!(
        !overtaken.contains(quote),
        "overtaken plan must not stay on the page: {overtaken}"
    );
}

fn seed_linked_feature() -> (
    common::personal::Fixture,
    EntityId,
    EntityId,
    EntityId,
    EntityId,
) {
    let case = common::personal::topup();
    let f = common::personal::Fixture::seed_with_format(&case, 2);
    let parent = case.parent.as_ref().unwrap();
    let update = add(&f.kb, &case.text, case.at);
    personal_file(
        &f.kb,
        &f.dir.path().join("feature"),
        &update,
        vec![
            json!({
                "type": "item", "op": "status", "item": parent, "project": "Topup",
                "to_status": case.status, "quote": "Topup voucher feature is stopped by compliance",
                "event": { "role": "observed", "basis": case.basis, "reason": "stopped by compliance" }
            }),
            json!({
                "type": "item", "op": "status", "item": parent, "project": "Topup",
                "to_status": "in_progress",
                "quote": "we will continue to run it again in 1/1/2027 after unblock",
                "event": {
                    "role": "planned", "basis": "explicit", "when": case.planned,
                    "date_text": "1/1/2027", "condition": case.condition
                }
            }),
        ],
    );
    let memory = Memory::load(&f.kb).unwrap();
    let feature = item_of(&memory, &update);
    let ui = f.sources["ui"].item.clone();
    let sort = f.sources["sort"].item.clone();
    let gift = f.sources["gift"].item.clone();
    (f, feature, ui, sort, gift)
}

fn confirm_links(kb: &pith_core::kb::Kb, when: DateTime<FixedOffset>) {
    let memory = Memory::load(kb).unwrap();
    let questions: Vec<_> = questions::derive(&memory.k, &memory.reg, &memory.st)
        .into_iter()
        .filter(|question| question.link.is_some())
        .collect();
    assert_eq!(questions.len(), 1, "{questions:?}");
    questions::answer(kb, &questions[0], &AnswerOption::LinkBoth, when).unwrap();
}

fn follow_up_ids(
    kb: &pith_core::kb::Kb,
    text: &str,
    when: DateTime<FixedOffset>,
) -> BTreeSet<EntityId> {
    let note = add(kb, text, when);
    Memory::load(kb)
        .unwrap()
        .filing(std::slice::from_ref(&note), &Config::default())
        .entities
        .into_iter()
        .map(|entity| entity.id)
        .collect()
}

#[test]
fn follow_up_topic_children_pull_confirmed_parent() {
    let (f, feature, ui, sort, gift) = seed_linked_feature();
    let kb = &f.kb;
    confirm_links(kb, at("2026-12-22T10:00:01+07:00"));
    let visible = follow_up_ids(
        kb,
        common::personal::topup().follow_up.as_ref().unwrap(),
        at("2026-12-23T10:00:00+07:00"),
    );
    assert!(
        visible.contains(&ui) || visible.contains(&sort),
        "{visible:?}"
    );
    assert!(
        visible.contains(&feature),
        "topic-found children must pull the confirmed parent: {visible:?}"
    );
    assert!(
        !visible.contains(&gift),
        "other project must stay out: {visible:?}"
    );
}

#[test]
fn follow_up_does_not_pull_parent_through_unconfirmed_or_excluded_links() {
    let (f, feature, ui, sort, gift) = seed_linked_feature();
    let kb = &f.kb;
    let follow = common::personal::topup().follow_up.unwrap();
    let unconfirmed = follow_up_ids(kb, &follow, at("2026-12-23T10:00:00+07:00"));
    assert!(
        !unconfirmed.contains(&feature),
        "unconfirmed link must not pull the parent: {unconfirmed:?}"
    );
    assert!(!unconfirmed.contains(&gift), "{unconfirmed:?}");

    confirm_links(kb, at("2026-12-22T10:00:01+07:00"));
    let memory = Memory::load(kb).unwrap();
    let links: Vec<_> = memory
        .k
        .assertions
        .iter()
        .filter(|assertion| {
            matches!(
                &assertion.body,
                pith_core::assertions::AssertionBody::PartOf { from, to }
                    if to == &feature && (from == &ui || from == &sort)
            ) && memory
                .st
                .graph
                .edges
                .get(&assertion.id)
                .is_some_and(|edge| edge.confirmed)
        })
        .map(|assertion| assertion.id.clone())
        .collect();
    assert_eq!(links.len(), 2, "{links:?}");
    feedback::decide(
        kb,
        &DecisionRequest {
            expected_revision: memory.decision_revision(),
            candidate_ids: links.clone(),
            forget: links,
            exclude: true,
            ..Default::default()
        },
        at("2026-12-23T11:00:00+07:00"),
    )
    .unwrap();
    let excluded = follow_up_ids(kb, &follow, at("2026-12-23T12:00:00+07:00"));
    assert!(
        !excluded.contains(&feature),
        "excluded link must not pull the parent: {excluded:?}"
    );
    assert!(!excluded.contains(&gift), "{excluded:?}");
}

#[test]
fn format_one_current_ask_and_item_page_stay_unchanged() {
    let (dir, kb) = setup();
    let note = file_item(
        &kb,
        &dir.path().join("f1"),
        "Payment retry is blocked.",
        at("2026-12-22T10:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Payment retry",
            "to_status": "blocked", "quote": "Payment retry is blocked."
        }),
    );
    let memory = Memory::load(&kb).unwrap();
    assert!(!memory.k.scoped_identity);
    let item = item_of(&memory, &note);
    let bundle = {
        let (loaded, idx) = memory::consistent(&kb).unwrap();
        loaded
            .retrieve(&idx, &current_plan("Payment retry"), 8_000)
            .unwrap()
    };
    assert_eq!(bundle.items.len(), 1, "{bundle:?}");
    assert_eq!(bundle.items[0].id, format!("row:{item}"));
    let rendered = page(&kb, &item);
    assert!(!rendered.contains("## Plans"), "{rendered}");
}
