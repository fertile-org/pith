#[test]
fn distinct_five() {
    assert_eq!(
        hits(&["a", "a", "x", "y", "z", "b", "c"], &["a", "b", "c"]),
        2
    );
}

fn hits(got: &[&str], want: &[&str]) -> usize {
    let mut seen = std::collections::BTreeSet::new();
    got.iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .take(5)
        .filter(|id| want.contains(id))
        .count()
}

mod common;

use common::personal::{self, Case, Fixture};
use pith_core::{
    ask::{self, Mode, QueryPlan},
    assertions::{AssertionBody, EventBasis, EventRole},
    config::Config,
    entities::{entity_id, EntityKind},
    extract,
    feedback::{self, DecisionRequest, MemoryFilter},
    filer,
    ids::{EntityId, FactId, NoteId},
    inbox::{self, Note},
    index::Index,
    llm::{JsonRequest, Model, ModelError},
    memory::Memory,
    questions::{self, AnswerOption},
    records::{Fact, FactBody, ItemOp, ItemStatus, Outcome, When},
    store, views,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    time::Instant,
};

#[test]
fn fixture_labels_are_consistent() {
    let mut projects = BTreeMap::new();
    let mut families = BTreeMap::new();
    let mut counts = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for (split, case) in personal::dataset() {
        let keys: BTreeSet<_> = case.history.iter().map(|row| &row.0).collect();
        assert_eq!(case.version, 1);
        assert_eq!(keys.len(), case.history.len());
        assert!(ids.insert(case.id.clone()), "{}", case.id);
        for list in [
            &case.relevant,
            &case.exclude,
            &case.active_sources,
            &case.forbidden_sources,
        ] {
            assert_eq!(
                list.iter().collect::<BTreeSet<_>>().len(),
                list.len(),
                "{}",
                case.id
            );
            assert!(list.iter().all(|key| keys.contains(key)), "{}", case.id);
        }
        assert!(case.relevant.iter().all(|key| !case.exclude.contains(key)));
        assert!(case
            .active_sources
            .iter()
            .all(|key| !case.forbidden_sources.contains(key)));
        if let Some(key) = &case.automatic_target {
            assert_eq!(&case.relevant, std::slice::from_ref(key));
        }
        assert_eq!(*families.entry(case.family).or_insert(split), split);
        for (_, project, _, _) in case.history {
            assert_eq!(*projects.entry(project).or_insert(split), split);
        }
        let count = counts
            .entry((split, case.intent, case.language))
            .or_insert((0, 0));
        count.0 += 1;
        count.1 += usize::from(case.automatic_target.is_some());
    }
    assert_eq!(counts.len(), 16);
    for ((split, intent, language), (total, resolvable)) in counts {
        let bonus = usize::from(split == "dev" && intent == "filing" && language == "english");
        assert_eq!(
            (total, resolvable),
            if split == "dev" {
                (10 + bonus, 8)
            } else {
                (50, 40)
            }
        );
    }
}

#[test]
fn harbor_block_and_plan_are_recovered_without_inventing_a_restart() {
    let case = personal::harbor();
    let f = Fixture::seed(&case);
    let snapshot = Memory::load(&f.kb).unwrap();
    let ui = &f.sources["ui"];
    let meadow = &f.sources["meadow"];
    assert_ne!(ui.item, meadow.item);
    assert_eq!(
        snapshot.reg.get(&ui.item).unwrap().name,
        snapshot.reg.get(&meadow.item).unwrap().name
    );
    assert_ne!(
        snapshot.st.items[&ui.item].project,
        snapshot.st.items[&meadow.item].project
    );
    assert_eq!(snapshot.notes.len(), case.history.len() + case.gap as usize);
    assert_eq!(
        snapshot
            .k
            .filed
            .iter()
            .map(|line| &line.batch)
            .collect::<BTreeSet<_>>()
            .len(),
        snapshot.notes.len()
    );
    assert!(snapshot
        .k
        .filed
        .iter()
        .all(|line| line.outcome == Outcome::Filed));
    assert!(snapshot
        .st
        .items
        .values()
        .all(|item| item.status == ItemStatus::Done));

    let parent = case.parent.as_ref().unwrap();
    let planned = case.planned.unwrap();
    let effective = case.effective.unwrap();
    let update = common::add(&f.kb, &case.text, case.at);
    let capture = snapshot.filing(std::slice::from_ref(&update), &Config::default());
    assert_eq!(capture.today, effective);
    assert_eq!(capture.tz, *case.at.offset());
    let recent: BTreeSet<_> = capture
        .recent
        .iter()
        .map(|(note, _)| note.id.clone())
        .collect();
    assert!(f
        .sources
        .values()
        .all(|source| !recent.contains(&source.note)));
    let visible: BTreeSet<_> = capture.entities.iter().map(|entity| &entity.id).collect();
    assert!(case
        .relevant
        .iter()
        .all(|key| visible.contains(&f.sources[key].item)));
    assert!(case
        .exclude
        .iter()
        .all(|key| !visible.contains(&f.sources[key].item)));
    assert_eq!(case.basis.as_deref(), Some("capture_inferred"));
    let replay = f.dir.path().join("replay");
    let status = &case.status.unwrap();
    let condition = case.condition.as_ref().unwrap();
    let date_quote = format!("1/1/2027 {condition}");
    personal::file_note(
        &f.kb,
        &replay,
        &update,
        vec![
            json!({"type":"item","op":"status","item":parent,"project":"Harbor",
            "to_status":status,"quote":"Harbor voucher feature is stopped by compliance"}),
            json!({"type":"item","op":"due","item":parent,"project":"Harbor",
            "due":planned,"quote":date_quote}),
        ],
    );
    let id = entity_id(EntityKind::Item, parent);
    let day = |date: &str| {
        format!("{date}T10:00:00{}", case.at.offset())
            .parse::<chrono::DateTime<chrono::FixedOffset>>()
            .unwrap()
    };
    let follow_up = common::add(&f.kb, case.follow_up.as_ref().unwrap(), day("2026-12-23"));
    personal::file_note(
        &f.kb,
        &replay,
        &follow_up,
        vec![json!({
            "type":"note","quote":follow_up.text,
        })],
    );

    let recover = |at: chrono::DateTime<chrono::FixedOffset>, expected_status, since| {
        let question = format!("What is the current status of {parent}?");
        let model = RecoveryModel {
            today: at.date_naive(),
            parent,
        };
        let (_, bundle) = ask::ask(&f.kb, &model, &Config::default(), &question, at).unwrap();
        let row = bundle
            .items
            .iter()
            .find(|row| row.id == format!("row:{id}"))
            .unwrap();
        let fields = row.fields.as_ref().unwrap();
        assert_eq!(fields["status"], json!(expected_status), "{at}");
        assert_eq!(fields["due"], json!(planned), "{at}");
        assert_eq!(row.date, Some(since), "{at}");
        let snapshot = Memory::load(&f.kb).unwrap();
        let facts: Vec<_> = row.facts.iter().map(|id| &snapshot.st.facts[id]).collect();
        assert!(facts.iter().any(|fact| fact.quote.contains(condition)));
        let actual_restart = facts
            .iter()
            .find_map(|fact| match (&fact.body, &fact.when) {
                (
                    FactBody::Item {
                        op: ItemOp::Status,
                        to_status: Some(ItemStatus::InProgress),
                        ..
                    },
                    Some(When::Day(date)),
                ) => Some(*date),
                (
                    FactBody::Item {
                        op: ItemOp::Status,
                        to_status: Some(ItemStatus::InProgress),
                        ..
                    },
                    _,
                ) => Some(fact.at.date_naive()),
                _ => None,
            });
        let input = Note {
            captured_at: at,
            ..follow_up.clone()
        };
        assert_eq!(
            snapshot.filing(&[input], &Config::default()).today,
            at.date_naive()
        );
        actual_restart
    };
    for date in ["2026-12-23", "2027-01-01", "2027-01-02"] {
        assert_eq!(
            recover(day(date), *status, effective),
            case.actual_restart,
            "{date}"
        );
    }

    let resumed = common::add(
        &f.kb,
        &format!("{parent} resumed on January 3, 2027."),
        day("2027-01-03"),
    );
    personal::file_note(
        &f.kb,
        &replay,
        &resumed,
        vec![json!({
            "type":"item","op":"status","item":parent,"project":"Harbor",
            "to_status":"in_progress","when":"2027-01-03","quote":resumed.text,
        })],
    );
    let actual_day = resumed.captured_at.date_naive();
    assert_eq!(
        recover(resumed.captured_at, ItemStatus::InProgress, actual_day),
        Some(actual_day)
    );
}

/// Format 2 Harbor sequence in one disposable KB. Model replies and clocks are
/// canned: this checks filing, questions, Memory, Graph, Ask and rebuild, not
/// real model quality, and it does not replace the owner's native app walkthrough.
#[test]
fn harbor_format_two_sequence_recovers_block_plan_links_and_rebuild() {
    let case = personal::harbor();
    let f = Fixture::seed_with_format(&case, 2);
    let snapshot = Memory::load(&f.kb).unwrap();
    assert!(snapshot.k.scoped_identity);
    let ui = f.sources["ui"].item.clone();
    let sort = f.sources["sort"].item.clone();
    let meadow = f.sources["meadow"].item.clone();
    let harbor = EntityId::new("project/harbor");
    assert_ne!(ui, meadow);
    assert_eq!(
        snapshot.reg.get(&ui).unwrap().name,
        snapshot.reg.get(&meadow).unwrap().name
    );
    assert_eq!(snapshot.st.items[&ui].project.as_ref(), Some(&harbor));
    assert_ne!(snapshot.st.items[&meadow].project.as_ref(), Some(&harbor));
    assert_eq!(snapshot.st.items[&ui].status, ItemStatus::Done);
    assert_eq!(snapshot.st.items[&sort].status, ItemStatus::Done);
    assert_eq!(snapshot.st.items[&meadow].status, ItemStatus::Done);
    assert_eq!(snapshot.notes.len(), case.history.len() + case.gap as usize);

    let parent_name = case.parent.as_ref().unwrap();
    let planned = case.planned.unwrap();
    let effective = case.effective.unwrap();
    let condition = case.condition.as_ref().unwrap();
    let blocked_quote = "Harbor voucher feature is stopped by compliance";
    let restart_quote = "we will continue to run it again in 1/1/2027 after unblock";
    let update = common::add(&f.kb, &case.text, case.at);
    let capture = snapshot.filing(std::slice::from_ref(&update), &Config::default());
    assert_eq!(capture.today, effective);
    let visible: BTreeSet<_> = capture.entities.iter().map(|entity| &entity.id).collect();
    assert!(visible.contains(&ui) && visible.contains(&sort));
    assert!(!visible.contains(&meadow));
    personal::file_note(
        &f.kb,
        &f.dir.path().join("harbor-format-two"),
        &update,
        vec![
            json!({
                "type": "item", "op": "status", "item": parent_name, "project": "Harbor",
                "to_status": case.status, "quote": blocked_quote,
                "event": { "role": "observed", "basis": case.basis, "reason": "stopped by compliance" }
            }),
            json!({
                "type": "item", "op": "status", "item": parent_name, "project": "Harbor",
                "to_status": "in_progress", "quote": restart_quote,
                "event": {
                    "role": "planned", "basis": "explicit", "when": planned,
                    "date_text": "1/1/2027", "condition": condition
                }
            }),
        ],
    );

    let filed = Memory::load(&f.kb).unwrap();
    let feature = filed
        .st
        .facts
        .values()
        .find(|fact| fact.note == update.id)
        .and_then(|fact| match &fact.body {
            FactBody::Item { item, .. } => Some(item.clone()),
            _ => None,
        })
        .expect("feature item");
    assert_eq!(filed.st.items[&feature].status, ItemStatus::Blocked);
    assert_eq!(filed.st.items[&feature].since, Some(effective));
    assert_eq!(filed.st.items[&ui].status, ItemStatus::Done);
    assert_eq!(filed.st.items[&sort].status, ItemStatus::Done);
    let day = pith_core::relationships::projection_day(&filed.k);
    let active = pith_core::relationships::active_assertions(&filed.k.assertions, day);
    assert!(active.iter().any(|(assertion, _)| matches!(
        &assertion.body,
        AssertionBody::Event {
            role: EventRole::Observed,
            basis: EventBasis::CaptureInferred,
            reason: Some(reason),
            when: Some(When::Day(when)),
            ..
        } if reason == "stopped by compliance" && *when == effective
    )));
    assert!(active.iter().any(|(assertion, _)| matches!(
        &assertion.body,
        AssertionBody::Event {
            role: EventRole::Planned,
            condition: Some(stored),
            when: Some(When::Day(when)),
            ..
        } if stored == condition
            && *when == planned
            && assertion.sources.iter().any(|source| source.quote == restart_quote)
    )));
    assert!(!filed.st.facts.values().any(|fact| {
        fact.note == update.id
            && matches!(
                &fact.body,
                FactBody::Item {
                    op: ItemOp::Status,
                    to_status: Some(ItemStatus::InProgress),
                    ..
                }
            )
    }));
    let questions = questions::derive(&filed.k, &filed.reg, &filed.st);
    let link_questions: Vec<_> = questions.iter().filter(|q| q.link.is_some()).collect();
    assert_eq!(link_questions.len(), 1, "{questions:?}");
    let question = link_questions[0];
    let link = question.link.as_ref().unwrap();
    let children: BTreeSet<_> = link.candidates.iter().map(|c| c.child.clone()).collect();
    assert_eq!(children, BTreeSet::from([ui.clone(), sort.clone()]));
    assert!(link.candidates.iter().all(|c| c.child != meadow));
    assert!(question.options.contains(&AnswerOption::LinkBoth));
    assert!(!question
        .options
        .iter()
        .any(|option| matches!(option, AnswerOption::PickEntity(_))));

    let candidate_ids = link.candidate_ids.clone();
    let preview = filed.decision_preview(&candidate_ids).unwrap();
    assert_eq!(preview.candidate_ids.len(), 2);
    assert_eq!(
        preview
            .candidates
            .iter()
            .filter_map(|entry| entry.assertion.clone())
            .collect::<BTreeSet<_>>(),
        candidate_ids.iter().cloned().collect::<BTreeSet<_>>()
    );
    let confirm_at = case.at + common::secs(1);
    let decision = feedback::decide(
        &f.kb,
        &DecisionRequest {
            expected_revision: preview.revision.clone(),
            candidate_ids: preview.candidate_ids.clone(),
            confirm: preview.candidate_ids.clone(),
            ..Default::default()
        },
        confirm_at,
    )
    .unwrap();

    let defects = std::cell::RefCell::new(Vec::<String>::new());
    let confirmed = Memory::load(&f.kb).unwrap();
    assert_eq!(confirmed.st.items[&feature].status, ItemStatus::Blocked);
    assert_eq!(confirmed.st.items[&ui].status, ItemStatus::Done);
    assert_eq!(confirmed.st.items[&sort].status, ItemStatus::Done);
    assert_eq!(
        confirmed
            .st
            .graph
            .parents(&ui, Some(&harbor))
            .cloned()
            .collect::<Vec<_>>(),
        [feature.clone()]
    );
    assert_eq!(
        confirmed
            .st
            .graph
            .parents(&sort, Some(&harbor))
            .cloned()
            .collect::<Vec<_>>(),
        [feature.clone()]
    );
    assert_eq!(confirmed.st.graph.parents(&meadow, None).count(), 0);
    let hierarchy = confirmed.memory_entries(&MemoryFilter {
        kind: Some("hierarchy".into()),
        confirmed: Some(true),
        ..Default::default()
    });
    for child in [&ui, &sort] {
        assert!(
            hierarchy.iter().any(|entry| {
                entry.active
                    && entry.confirmed
                    && entry.affected.contains(child)
                    && entry.affected.contains(&feature)
            }),
            "{hierarchy:?}"
        );
    }
    assert!(!hierarchy.iter().any(|entry| entry.affected.contains(&meadow)));
    let parent_page = item_page(&f.kb.root, &confirmed, &feature);
    assert!(parent_page.contains("- Status: blocked"), "{parent_page}");
    assert!(parent_page.contains("## Confirmed links"), "{parent_page}");
    assert!(parent_page.contains("Contains:"), "{parent_page}");
    if !(parent_page.contains(restart_quote) || parent_page.contains(condition)) {
        defects
            .borrow_mut()
            .push("Graph parent page omitted the planned restart and its condition".into());
    }
    let ui_page = item_page(&f.kb.root, &confirmed, &ui);
    assert!(ui_page.contains("- Status: done"), "{ui_page}");
    assert!(
        ui_page.contains(&format!(
            "Part of: [{}]",
            confirmed.reg.get(&feature).unwrap().name
        )),
        "{ui_page}"
    );
    let meadow_page = item_page(&f.kb.root, &confirmed, &meadow);
    assert!(!meadow_page.contains("Part of:"), "{meadow_page}");

    let day_at = |date: &str| {
        format!("{date}T10:00:00{}", case.at.offset())
            .parse::<chrono::DateTime<chrono::FixedOffset>>()
            .unwrap()
    };
    let follow_up = common::add(
        &f.kb,
        case.follow_up.as_ref().unwrap(),
        day_at("2026-12-23"),
    );
    let follow_ctx = Memory::load(&f.kb)
        .unwrap()
        .filing(std::slice::from_ref(&follow_up), &Config::default());
    let follow_visible: BTreeSet<_> = follow_ctx
        .entities
        .iter()
        .map(|entity| &entity.id)
        .collect();
    if !follow_visible.contains(&feature) {
        defects.borrow_mut().push(format!(
            "Vietnamese follow-up did not reuse the confirmed parent link: {follow_visible:?}"
        ));
    }
    assert!(!follow_visible.contains(&meadow));
    personal::file_note(
        &f.kb,
        &f.dir.path().join("harbor-format-two-follow"),
        &follow_up,
        vec![json!({ "type": "note", "quote": follow_up.text })],
    );
    let after_follow = Memory::load(&f.kb).unwrap();
    assert!(
        questions::derive(&after_follow.k, &after_follow.reg, &after_follow.st)
            .iter()
            .all(|q| q.link.is_none()),
        "settled link question must not repeat"
    );
    assert_eq!(after_follow.st.graph.parents(&ui, Some(&harbor)).count(), 1);
    assert_eq!(
        after_follow.st.graph.parents(&sort, Some(&harbor)).count(),
        1
    );

    let recover =
        |at: chrono::DateTime<chrono::FixedOffset>, expected_status, since, expect_plan: bool| {
            let question = format!("What is the current status of {parent_name}?");
            let model = RecoveryModel {
                today: at.date_naive(),
                parent: parent_name,
            };
            let (_, bundle) = ask::ask(&f.kb, &model, &Config::default(), &question, at).unwrap();
            let row = bundle
                .items
                .iter()
                .find(|row| row.id == format!("row:{feature}"))
                .unwrap();
            let fields = row.fields.as_ref().unwrap();
            assert_eq!(fields["status"], json!(expected_status), "{at}");
            assert_eq!(row.date, Some(since), "{at}");
            let snapshot = Memory::load(&f.kb).unwrap();
            let facts: Vec<_> = row.facts.iter().map(|id| &snapshot.st.facts[id]).collect();
            if expect_plan
                && !bundle.items.iter().any(|item| {
                    item.quote.as_deref() == Some(restart_quote)
                        && item.text.contains("planned")
                        && item.text.contains(&planned.to_string())
                        && item.text.contains(condition)
                })
            {
                defects.borrow_mut().push(format!(
                    "Ask on {at} omitted the planned restart and condition"
                ));
            }
            let actual_restart = facts
                .iter()
                .find_map(|fact| match (&fact.body, &fact.when) {
                    (
                        FactBody::Item {
                            op: ItemOp::Status,
                            to_status: Some(ItemStatus::InProgress),
                            ..
                        },
                        Some(When::Day(date)),
                    ) => Some(*date),
                    (
                        FactBody::Item {
                            op: ItemOp::Status,
                            to_status: Some(ItemStatus::InProgress),
                            ..
                        },
                        _,
                    ) => Some(fact.at.date_naive()),
                    _ => None,
                });
            actual_restart
        };
    for date in ["2026-12-23", "2027-01-01", "2027-01-02"] {
        assert_eq!(
            recover(day_at(date), ItemStatus::Blocked, effective, true),
            case.actual_restart,
            "{date}"
        );
        let asked = Memory::load(&f.kb).unwrap();
        assert_eq!(asked.st.items[&feature].status, ItemStatus::Blocked);
        assert_eq!(asked.st.items[&ui].status, ItemStatus::Done);
        assert_eq!(asked.st.items[&sort].status, ItemStatus::Done);
    }

    let resumed = common::add(
        &f.kb,
        &format!("{parent_name} resumed on January 3, 2027."),
        day_at("2027-01-03"),
    );
    personal::file_note(
        &f.kb,
        &f.dir.path().join("harbor-format-two-resume"),
        &resumed,
        vec![json!({
            "type": "item", "op": "status", "item": parent_name, "project": "Harbor",
            "to_status": "in_progress", "quote": resumed.text,
            "event": {
                "role": "observed", "basis": "explicit", "when": "2027-01-03",
                "date_text": "January 3, 2027"
            }
        })],
    );
    let actual_day = resumed.captured_at.date_naive();
    assert_eq!(
        recover(
            resumed.captured_at,
            ItemStatus::InProgress,
            actual_day,
            false
        ),
        Some(actual_day)
    );

    let undo =
        questions::undo_batch(&f.kb, &decision, day_at("2027-01-03") + common::secs(1)).unwrap();
    let undone = Memory::load(&f.kb).unwrap();
    assert_eq!(undone.st.graph.parents(&ui, Some(&harbor)).count(), 0);
    assert_eq!(undone.st.graph.parents(&sort, Some(&harbor)).count(), 0);
    assert_eq!(
        questions::derive(&undone.k, &undone.reg, &undone.st)
            .iter()
            .filter(|q| q.link.is_some())
            .count(),
        1
    );
    questions::undo_batch(&f.kb, &undo, day_at("2027-01-03") + common::secs(2)).unwrap();
    let redone = Memory::load(&f.kb).unwrap();
    assert_eq!(redone.st.graph.parents(&ui, Some(&harbor)).count(), 1);
    assert_eq!(redone.st.graph.parents(&sort, Some(&harbor)).count(), 1);
    assert!(questions::derive(&redone.k, &redone.reg, &redone.st)
        .iter()
        .all(|q| q.link.is_none()));

    let stale = redone.decision_preview(&candidate_ids).unwrap();
    let stale_revision = stale.revision.clone();
    let interloper = common::add(
        &f.kb,
        "Unrelated capture after preview",
        day_at("2027-01-03") + common::secs(3),
    );
    personal::file_note(
        &f.kb,
        &f.dir.path().join("harbor-format-two-stale"),
        &interloper,
        vec![json!({ "type": "note", "quote": interloper.text })],
    );
    let before_stale = Memory::load(&f.kb).unwrap().decision_revision();
    let err = feedback::decide(
        &f.kb,
        &DecisionRequest {
            expected_revision: stale_revision,
            candidate_ids: stale.candidate_ids.clone(),
            confirm: stale.candidate_ids.clone(),
            ..Default::default()
        },
        day_at("2027-01-03") + common::secs(4),
    )
    .unwrap_err();
    assert!(
        err.downcast_ref::<feedback::RefreshRequired>().is_some(),
        "{err:#}"
    );
    assert_eq!(
        Memory::load(&f.kb).unwrap().decision_revision(),
        before_stale
    );

    let live = Memory::load(&f.kb).unwrap();
    let ui_link = live
        .k
        .assertions
        .iter()
        .find(|assertion| {
            matches!(&assertion.body, AssertionBody::PartOf { from, to } if from == &ui && to == &feature)
                && live.st.graph.edges.get(&assertion.id).is_some_and(|edge| edge.confirmed)
        })
        .unwrap()
        .id
        .clone();
    feedback::decide(
        &f.kb,
        &DecisionRequest {
            expected_revision: live.decision_revision(),
            candidate_ids: vec![ui_link.clone()],
            forget: vec![ui_link.clone()],
            exclude: true,
            ..Default::default()
        },
        day_at("2027-01-03") + common::secs(5),
    )
    .unwrap();
    let excluded = Memory::load(&f.kb).unwrap();
    assert_eq!(excluded.st.graph.parents(&ui, Some(&harbor)).count(), 0);
    assert_eq!(excluded.st.graph.parents(&sort, Some(&harbor)).count(), 1);
    assert!(!pith_core::relationships::active_exclusions(
        &excluded.k.assertions,
        day_at("2027-01-03").date_naive()
    )
    .is_empty());
    let retry = common::add(
        &f.kb,
        "Voucher UI is part of Harbor voucher feature",
        day_at("2027-01-03") + common::secs(6),
    );
    personal::file_note(
        &f.kb,
        &f.dir.path().join("harbor-format-two-exclude"),
        &retry,
        vec![json!({ "type": "note", "quote": retry.text })],
    );
    let still_excluded = Memory::load(&f.kb).unwrap();
    assert!(!still_excluded
        .st
        .graph
        .edges
        .values()
        .any(|edge| edge.from == ui && edge.to.as_ref() == Some(&feature)));
    assert!(
        questions::derive(&still_excluded.k, &still_excluded.reg, &still_excluded.st)
            .iter()
            .all(|q| q.link.as_ref().is_none_or(|link| {
                link.candidates
                    .iter()
                    .all(|candidate| candidate.child != ui)
            }))
    );

    let incremental = Memory::load(&f.kb).unwrap();
    filer::rebuild(&f.kb).unwrap();
    let rebuilt = Memory::from_parts(inbox::read_all(&f.kb).unwrap(), store::load(&f.kb).unwrap());
    assert_eq!(incremental.st.graph, rebuilt.st.graph);
    assert_eq!(incremental.st.items, rebuilt.st.items);
    assert_eq!(
        questions::derive(&incremental.k, &incremental.reg, &incremental.st)
            .iter()
            .map(|q| q.id.clone())
            .collect::<Vec<_>>(),
        questions::derive(&rebuilt.k, &rebuilt.reg, &rebuilt.st)
            .iter()
            .map(|q| q.id.clone())
            .collect::<Vec<_>>()
    );
    let incremental_rows = incremental.memory_entries(&MemoryFilter::default());
    let rebuilt_rows = rebuilt.memory_entries(&MemoryFilter::default());
    assert_eq!(incremental_rows, rebuilt_rows);
    let defects = defects.into_inner();
    assert!(defects.is_empty(), "{}", defects.join("\n"));
}

fn item_page(root: &std::path::Path, memory: &Memory, id: &EntityId) -> String {
    let slug = views::slug(id);
    let path = root.join("state/items").join(format!("{slug}.md"));
    std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "missing graph page for {} ({})",
            memory
                .reg
                .get(id)
                .map(|e| e.name.as_str())
                .unwrap_or(id.as_str()),
            path.display()
        )
    })
}

struct RecoveryModel<'a> {
    today: chrono::NaiveDate,
    parent: &'a str,
}

impl Model for RecoveryModel<'_> {
    fn complete_json(&self, request: &JsonRequest) -> Result<Value, ModelError> {
        let input: Value = serde_json::from_str(&request.user).unwrap();
        if let Some(today) = input.get("today") {
            assert_eq!(*today, json!(self.today));
            Ok(json!({"mode":"current","entities":[self.parent],"types":["item"],"terms":[]}))
        } else {
            assert!(input["bundle"]["items"].is_array());
            Ok(json!({"summary":"","claims":[]}))
        }
    }

    fn label(&self) -> String {
        "synthetic recovery".into()
    }
}

#[derive(Default)]
struct Prediction {
    ids: Vec<String>,
    sources: Vec<String>,
    prompt_bytes: usize,
    budget_tokens: Option<usize>,
    error: Option<String>,
}

fn request_bytes(req: &pith_core::llm::JsonRequest) -> usize {
    req.user.len() + req.system.len() + req.schema.to_string().len()
}

fn item_id(fact: &Fact) -> Option<&EntityId> {
    match &fact.body {
        FactBody::Item { item, .. } => Some(item),
        _ => None,
    }
}

#[derive(Default)]
struct StageTimes {
    inbox_us: Vec<u128>,
    store_us: Vec<u128>,
    snapshot_build_us: Vec<u128>,
    snapshot_compare_us: Vec<u128>,
    checked_us: Vec<u128>,
    query_us: Vec<u128>,
    scope_us: Vec<u128>,
    bundle_us: Vec<u128>,
}

fn percentile_us(samples: &[u128], pct: usize) -> u128 {
    if samples.is_empty() {
        return 0;
    }
    let mut ordered = samples.to_vec();
    ordered.sort_unstable();
    ordered[(ordered.len() * pct).div_ceil(100) - 1]
}

fn stage_fields(name: &str, samples: &[u128]) -> Value {
    json!({
        format!("{name}_samples"): samples.len(),
        format!("{name}_p50_us"): percentile_us(samples, 50),
        format!("{name}_p95_us"): percentile_us(samples, 95),
    })
}

fn print_stage_summary(label: &str, stages: &StageTimes) {
    let mut row = json!({
        "stage_timings": label,
        "measures": {
            "inbox": "inbox::read_all",
            "store": "store::load_with_notes",
            "snapshot_build": "Memory::from_parts, the cache-miss constructor",
            "snapshot_compare": "warm Memory::observe after the snapshot is cached",
            "checked": "public Index::checked",
            "query": "idx.search inside ask::try_retrieve_inner; filing cases have no query stage",
            "scope": "ask cases: hit filtering and conversion after search, including events.item and unfiled matching; filing cases: Memory::filing",
            "bundle": "ask cases: bundle assembly and budget trimming in try_retrieve_inner; filing cases: extract::request",
        },
    });
    let object = row.as_object_mut().unwrap();
    for (name, samples) in [
        ("inbox", stages.inbox_us.as_slice()),
        ("store", stages.store_us.as_slice()),
        ("snapshot_build", stages.snapshot_build_us.as_slice()),
        ("snapshot_compare", stages.snapshot_compare_us.as_slice()),
        ("checked", stages.checked_us.as_slice()),
        ("query", stages.query_us.as_slice()),
        ("scope", stages.scope_us.as_slice()),
        ("bundle", stages.bundle_us.as_slice()),
    ] {
        object.extend(stage_fields(name, samples).as_object().unwrap().clone());
    }
    println!("{row}");
}

fn measure_stages(case: &Case, f: &Fixture, stages: &mut StageTimes) {
    use pith_core::index::Index;

    let (snapshot, inbox_us, store_us, snapshot_build_us, snapshot_compare_us) =
        Memory::shared_load_stages(&f.kb).unwrap();
    stages.inbox_us.push(inbox_us);
    stages.store_us.push(store_us);
    stages.snapshot_build_us.push(snapshot_build_us);
    stages.snapshot_compare_us.push(snapshot_compare_us);
    let start = Instant::now();
    let _checked = Index::checked(&f.kb, &snapshot.k, &snapshot.notes).unwrap();
    stages.checked_us.push(start.elapsed().as_micros());
    if case.intent == "ask" {
        let plan = QueryPlan {
            entities: vec![],
            types: vec![],
            from: None,
            to: None,
            known_at: None,
            effective_on: None,
            mode: Mode::Search,
            terms: vec![case.text.clone()],
        };
        let idx = Index::open(&f.kb).unwrap();
        ask::begin_retrieve_stages();
        let bundle = snapshot.retrieve(&idx, &plan, 6000).unwrap();
        let retrieve = ask::take_retrieve_stages().expect("retrieve stages");
        stages.query_us.push(retrieve.query_us);
        stages.scope_us.push(retrieve.scope_us);
        stages.bundle_us.push(retrieve.bundle_us);
        std::hint::black_box(bundle.items.len());
    } else {
        let input = Note {
            id: NoteId::new("n_evaluation_input"),
            device: "synthetic".into(),
            captured_at: case.at,
            text: case.text.clone(),
        };
        let start = Instant::now();
        let context = snapshot.filing(&[input], &Config::default());
        stages.scope_us.push(start.elapsed().as_micros());
        let start = Instant::now();
        let prompt = extract::request(&context);
        stages.bundle_us.push(start.elapsed().as_micros());
        std::hint::black_box(prompt.user.len());
    }
}

fn lexical_control(case: &Case, f: &Fixture) -> Prediction {
    use pith_core::index::Index;

    let snapshot = Memory::load(&f.kb).unwrap();
    if case.intent == "ask" {
        let plan_request = ask::plan_request(&case.text, &snapshot.reg, case.at.date_naive());
        // Use the question unchanged as the search term. This keeps the
        // baseline independent of a model provider and the labels.
        let plan = QueryPlan {
            entities: vec![],
            types: vec![],
            from: None,
            to: None,
            known_at: None,
            effective_on: None,
            mode: Mode::Search,
            terms: vec![case.text.clone()],
        };
        let budget_tokens = 6000;
        match snapshot.retrieve(&Index::open(&f.kb).unwrap(), &plan, budget_tokens) {
            Ok(bundle) => {
                let mut ids = Vec::new();
                let mut sources = Vec::new();
                for row in &bundle.items {
                    sources.push(row.id.clone());
                    if row.kind == "fact" {
                        let fact = &snapshot.st.facts[&FactId::new(&row.id)];
                        ids.extend(item_id(fact).map(ToString::to_string));
                    } else {
                        ids.extend(
                            snapshot
                                .st
                                .facts
                                .values()
                                .filter(|fact| fact.note.as_str() == row.id)
                                .filter_map(item_id)
                                .map(ToString::to_string),
                        );
                    }
                }
                Prediction {
                    ids,
                    sources,
                    budget_tokens: Some(budget_tokens),
                    prompt_bytes: request_bytes(&plan_request)
                        + request_bytes(&ask::answer_request(&case.text, &bundle)),
                    error: None,
                }
            }
            Err(err) => Prediction {
                error: Some(err.to_string()),
                ..Prediction::default()
            },
        }
    } else {
        let input = Note {
            id: NoteId::new("n_evaluation_input"),
            device: "synthetic".into(),
            captured_at: case.at,
            text: case.text.clone(),
        };
        let context = snapshot.filing(&[input], &Config::default());
        // Phase 1 has no filing ranking. Score item candidates in request
        // order, then project recent evidence to the items it references.
        let ids = context
            .entities
            .iter()
            .filter(|entity| entity.kind == EntityKind::Item)
            .map(|entity| &entity.id)
            .chain(context.open_items.iter().map(|(id, _)| id))
            .chain(
                context
                    .recent
                    .iter()
                    .flat_map(|(_, facts)| facts.iter().filter_map(item_id)),
            )
            .map(ToString::to_string)
            .collect();
        let sources = context
            .recent
            .iter()
            .flat_map(|(note, facts)| {
                std::iter::once(note.id.to_string()).chain(facts.iter().map(|f| f.id.to_string()))
            })
            .collect();
        Prediction {
            ids,
            sources,
            prompt_bytes: request_bytes(&extract::request(&context)),
            ..Prediction::default()
        }
    }
}

#[derive(Default, Serialize)]
struct Counts {
    queries: usize,
    recall_hits: usize,
    recall_gold: usize,
    empty_gold: usize,
    empty_gold_false_positives: usize,
    queries_with_forbidden_target_in_top_five: usize,
    active_sources_available: usize,
    active_sources_gold: usize,
    queries_with_forbidden_source_available: usize,
    missing_predictions: usize,
}

impl Counts {
    fn add(&mut self, row: &Self) {
        self.queries += row.queries;
        self.recall_hits += row.recall_hits;
        self.recall_gold += row.recall_gold;
        self.empty_gold += row.empty_gold;
        self.empty_gold_false_positives += row.empty_gold_false_positives;
        self.queries_with_forbidden_target_in_top_five +=
            row.queries_with_forbidden_target_in_top_five;
        self.active_sources_available += row.active_sources_available;
        self.active_sources_gold += row.active_sources_gold;
        self.queries_with_forbidden_source_available += row.queries_with_forbidden_source_available;
        self.missing_predictions += row.missing_predictions;
    }
}

fn score(case: &Case, f: &Fixture, prediction: &Prediction) -> Counts {
    let refs = |keys: &[String]| {
        keys.iter()
            .map(|key| f.sources[key].item.as_str())
            .collect::<BTreeSet<_>>()
    };
    let want = refs(&case.relevant);
    let excluded = refs(&case.exclude);
    let forbidden = excluded.difference(&want).copied().collect::<Vec<_>>();
    let available = |key: &str| {
        let source = &f.sources[key];
        prediction
            .sources
            .iter()
            .any(|id| id == source.fact.as_str() || id == source.note.as_str())
    };
    let ids: Vec<_> = prediction.ids.iter().map(String::as_str).collect();
    Counts {
        queries: 1,
        recall_hits: hits(&ids, &want.iter().copied().collect::<Vec<_>>()),
        recall_gold: want.len(),
        empty_gold: usize::from(case.relevant.is_empty()),
        empty_gold_false_positives: usize::from(case.relevant.is_empty() && !ids.is_empty()),
        queries_with_forbidden_target_in_top_five: usize::from(hits(&ids, &forbidden) > 0),
        active_sources_available: case
            .active_sources
            .iter()
            .filter(|key| available(key))
            .count(),
        active_sources_gold: case.active_sources.len(),
        queries_with_forbidden_source_available: usize::from(
            case.forbidden_sources.iter().any(|key| available(key)),
        ),
        missing_predictions: usize::from(prediction.error.is_some()),
    }
}

#[test]
fn superseded_source_does_not_make_the_active_identity_forbidden() {
    let (_, case) = personal::dataset()
        .find(|(_, case)| case.ambiguity == "stale_citation")
        .unwrap();
    let fixture = Fixture::seed(&case);
    let stale = &fixture.sources["superseded"];
    assert_eq!(stale.item, fixture.sources["target"].item);
    assert_ne!(stale.fact, fixture.sources["target"].fact);
    let counts = score(
        &case,
        &fixture,
        &Prediction {
            ids: vec![stale.item.to_string()],
            sources: vec![stale.fact.to_string()],
            ..Prediction::default()
        },
    );
    assert_eq!((counts.recall_hits, counts.recall_gold), (1, 1));
    assert_eq!(counts.queries_with_forbidden_target_in_top_five, 0);
    assert_eq!(counts.active_sources_available, 0);
    assert_eq!(counts.queries_with_forbidden_source_available, 1);
}

fn unavailable_reason(mode: &str, product_revision: &str) -> Option<&'static str> {
    match mode {
        "phase_1" if product_revision == personal::PHASE_ONE_PRODUCT => None,
        "phase_1" => Some("product_revision_mismatch"),
        "phase_2" | "phase_2_format_1" => None,
        _ => Some("mode_unimplemented"),
    }
}

fn knowledge_format(mode: &str) -> Option<u32> {
    match mode {
        "phase_1" | "phase_2_format_1" => Some(1),
        "phase_2" => Some(2),
        _ => None,
    }
}

type SummaryKey = (String, &'static str, String, String, String);

fn record_summary(
    totals: &mut BTreeMap<SummaryKey, Counts>,
    mode: &str,
    split: &'static str,
    case: &Case,
    scores: &Counts,
) {
    for (language, ambiguity) in [
        ("all", "all"),
        (&case.language, "all"),
        ("all", &case.ambiguity),
        (&case.language, &case.ambiguity),
    ] {
        totals
            .entry((
                mode.to_string(),
                split,
                case.intent.clone(),
                language.into(),
                ambiguity.into(),
            ))
            .or_default()
            .add(scores);
    }
}

#[test]
fn phase_one_rejects_changed_product_and_preserves_harness_independence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for path in [
        "core/src",
        "core/prompts",
        "core/templates",
        "connectors/src",
        "core/tests",
    ] {
        std::fs::create_dir_all(root.join(path)).unwrap();
    }
    for path in [
        "Cargo.lock",
        "Cargo.toml",
        "core/Cargo.toml",
        "connectors/Cargo.toml",
        "core/src/lib.rs",
    ] {
        std::fs::write(root.join(path), path).unwrap();
    }
    let original = personal::product_revision(root).unwrap();
    std::fs::write(
        root.join("core/tests/personal_eval.rs"),
        "changed evaluation",
    )
    .unwrap();
    assert_eq!(personal::product_revision(root).unwrap(), original);
    std::fs::write(root.join("core/prompts/plan.md"), "new prompt").unwrap();
    let with_prompt = personal::product_revision(root).unwrap();
    assert_ne!(with_prompt, original);
    std::fs::write(root.join("Cargo.lock"), "changed dependency").unwrap();
    let changed = personal::product_revision(root).unwrap();
    assert_ne!(changed, with_prompt);
    assert_eq!(
        unavailable_reason("phase_1", &changed),
        Some("product_revision_mismatch")
    );
    assert_eq!(
        unavailable_reason("phase_1", personal::PHASE_ONE_PRODUCT),
        None
    );
}

#[test]
fn phase_two_is_available_and_summaries_stay_per_mode() {
    assert_eq!(unavailable_reason("phase_2", "live-product"), None);
    assert_eq!(unavailable_reason("phase_2_format_1", "live-product"), None);
    assert_eq!(
        unavailable_reason("phase_1", "live-product"),
        Some("product_revision_mismatch")
    );
    assert_eq!(
        unavailable_reason("phase_1", personal::PHASE_ONE_PRODUCT),
        None
    );
    assert_eq!(
        unavailable_reason("semantic_only", personal::PHASE_ONE_PRODUCT),
        Some("mode_unimplemented")
    );
    assert_eq!(
        unavailable_reason("summaries", "live-product"),
        Some("mode_unimplemented")
    );
    assert_eq!(knowledge_format("phase_2"), Some(2));
    assert_eq!(knowledge_format("phase_2_format_1"), Some(1));
    assert_eq!(knowledge_format("phase_1"), Some(1));

    let (split, case) = personal::dataset().next().unwrap();
    let mut totals = BTreeMap::new();
    record_summary(
        &mut totals,
        "phase_2",
        split,
        &case,
        &Counts {
            queries: 1,
            recall_hits: 1,
            recall_gold: 1,
            ..Counts::default()
        },
    );
    record_summary(
        &mut totals,
        "phase_2_format_1",
        split,
        &case,
        &Counts {
            queries: 1,
            recall_hits: 0,
            recall_gold: 1,
            ..Counts::default()
        },
    );
    assert_eq!(totals.len(), 8);
    let phase_two = totals
        .get(&(
            "phase_2".into(),
            split,
            case.intent.clone(),
            "all".into(),
            "all".into(),
        ))
        .unwrap();
    let format_one = totals
        .get(&(
            "phase_2_format_1".into(),
            split,
            case.intent.clone(),
            "all".into(),
            "all".into(),
        ))
        .unwrap();
    assert_eq!((phase_two.queries, phase_two.recall_hits), (1, 1));
    assert_eq!((format_one.queries, format_one.recall_hits), (1, 0));
}

#[test]
fn lexical_search_survives_missing_and_corrupt_semantic_sidecar() {
    let (_, case) = personal::dataset().next().unwrap();
    let f = Fixture::seed(&case);
    filer::rebuild(&f.kb).unwrap();
    let before = Index::open(&f.kb).unwrap().search(&case.text, 5).unwrap();
    assert!(!pith_core::semantic::sidecar_path(&f.kb).exists());
    std::fs::write(
        pith_core::semantic::sidecar_path(&f.kb),
        b"corrupt semantic sidecar",
    )
    .unwrap();
    let after = Index::open(&f.kb).unwrap().search(&case.text, 5).unwrap();
    assert_eq!(before, after);
}

#[test]
fn format_two_seed_keeps_the_same_source_identities() {
    let (_, gapless) = personal::dataset().find(|(_, case)| case.gap == 0).unwrap();
    for case in [gapless, personal::harbor()] {
        let format_one = Fixture::seed(&case);
        let format_two = Fixture::seed_with_format(&case, 2);
        assert_eq!(
            std::fs::read_to_string(format_one.kb.facts_root().join("FORMAT")).unwrap(),
            "1\n"
        );
        assert_eq!(
            std::fs::read_to_string(format_two.kb.facts_root().join("FORMAT")).unwrap(),
            "2\n"
        );
        assert_eq!(format_one.sources, format_two.sources, "{}", case.id);
        let one = Memory::load(&format_one.kb).unwrap();
        let two = Memory::load(&format_two.kb).unwrap();
        assert!(!one.k.scoped_identity, "{}", case.id);
        assert!(two.k.scoped_identity, "{}", case.id);
        assert_eq!(one.notes.len(), two.notes.len(), "{}", case.id);
        for (key, source) in &format_one.sources {
            assert_eq!(
                one.st.items[&source.item].project, two.st.items[&source.item].project,
                "{} {key}",
                case.id
            );
            assert_eq!(
                one.reg.get(&source.item).unwrap().name,
                two.reg.get(&source.item).unwrap().name,
                "{} {key}",
                case.id
            );
        }
    }
}

#[test]
#[ignore = "writes per-query synthetic logs and stratified results to a temporary folder"]
fn compare_modes() {
    let out = tempfile::Builder::new()
        .prefix("pith-personal-eval-")
        .tempdir()
        .unwrap();
    let mut raw =
        std::io::BufWriter::new(std::fs::File::create(out.path().join("queries.jsonl")).unwrap());
    let mut totals = BTreeMap::<SummaryKey, Counts>::new();
    let mut stages = StageTimes::default();
    let compare_start = Instant::now();
    let mut lexical_control_us = 0u128;
    let mut stage_pass_us = 0u128;
    let revision = personal::dataset_revision();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let product_revision = personal::product_revision(&root).unwrap();
    const MODES: [&str; 8] = [
        "phase_1",
        "phase_2",
        "phase_2_format_1",
        "semantic_only",
        "fused",
        "fused_graph",
        "json_rounds",
        "summaries",
    ];
    for (split, case) in personal::dataset() {
        let mut format_one = None;
        let mut format_two = None;
        for mode in MODES {
            let format = knowledge_format(mode);
            let mut row = json!({"mode":mode, "dataset_revision":revision,
                "product_revision":product_revision, "split":split, "query":case.id,
                "intent":case.intent, "language":case.language, "ambiguity":case.ambiguity,
                "knowledge_format":format});
            if let Some(reason) = unavailable_reason(mode, &product_revision) {
                row["available"] = json!(false);
                row["reason"] = json!(reason);
                if mode == "phase_1" {
                    row["required_product_revision"] = json!(personal::PHASE_ONE_PRODUCT);
                }
            } else {
                let format = format.expect("available modes have a knowledge format");
                let slot = if format == 2 {
                    &mut format_two
                } else {
                    &mut format_one
                };
                let f = slot.get_or_insert_with(|| {
                    let f = Fixture::seed_with_format(&case, format);
                    filer::rebuild(&f.kb).unwrap();
                    f
                });
                let start = Instant::now();
                let prediction = lexical_control(&case, f);
                let latency_us = start.elapsed().as_micros();
                lexical_control_us += latency_us;
                let stage_start = Instant::now();
                measure_stages(&case, f, &mut stages);
                stage_pass_us += stage_start.elapsed().as_micros();
                let scores = score(&case, f, &prediction);
                record_summary(&mut totals, mode, split, &case, &scores);
                row.as_object_mut().unwrap().extend(serde_json::from_value::<serde_json::Map<String, Value>>(json!({
                    "available":true, "latency_us":latency_us, "result_ids":prediction.ids,
                    "candidate_source_ids":prediction.sources, "citations":null,
                    "budget_tokens":prediction.budget_tokens, "prompt_bytes":prediction.prompt_bytes,
                    "prompt_tokens":null, "estimated_prompt_tokens":prediction.prompt_bytes.div_ceil(3), "model_calls":0, "external_tool_calls":0,
                    "automatic_attempts":0, "automatic_precision":null, "automatic_coverage":0,
                    "automatic_abstentions":null, "expected_questions":case.expected_questions,
                    "unnecessary_questions":null, "repeated_settled_questions":null,
                    "unsupported_merges":null, "stale_claims":null, "contradictory_evidence_lost":null,
                    "scores":scores, "error":prediction.error
                })).unwrap());
            }
            writeln!(raw, "{row}").unwrap();
        }
    }
    raw.flush().unwrap();
    let mut summary =
        std::io::BufWriter::new(std::fs::File::create(out.path().join("summary.jsonl")).unwrap());
    for ((mode, split, intent, language, ambiguity), counts) in totals {
        writeln!(
            summary,
            "{}",
            json!({"mode":mode, "dataset_revision":revision, "product_revision":product_revision,
                "split":split, "intent":intent, "language":language, "ambiguity":ambiguity, "counts":counts})
        )
        .unwrap();
    }
    summary.flush().unwrap();
    print_stage_summary("compare_modes", &stages);
    println!(
        "{}",
        json!({
            "lexical_control_ms": lexical_control_us / 1000,
            "lexical_control_includes_stage_pass": false,
            "stage_pass_ms": stage_pass_us / 1000,
            "compare_modes_ms": compare_start.elapsed().as_millis(),
            "compare_modes_includes_stage_pass": true,
        })
    );
    println!("Synthetic evaluation logs: {}", out.keep().display());
}

#[test]
fn held_out_search_compares_lexical_and_shared_modes() {
    let mut lexical_hits = 0usize;
    let mut search_hits = 0usize;
    let mut n = 0usize;
    for (split, case) in personal::dataset() {
        if split != "held_out" || case.ambiguity != "paraphrase" {
            continue;
        }
        if n >= 8 {
            break;
        }
        n += 1;
        let fixture = Fixture::seed(&case);
        filer::rebuild(&fixture.kb).unwrap();
        let snapshot = Memory::load(&fixture.kb).unwrap();
        let lexical = lexical_control(&case, &fixture);
        let page = snapshot
            .search(
                &fixture.kb,
                pith_core::memory::SearchRequest {
                    intent: if case.intent == "filing" {
                        pith_core::memory::Intent::Filing
                    } else {
                        pith_core::memory::Intent::Current
                    },
                    text: case.text.clone(),
                    anchors: Vec::new(),
                    allowed_ids: None,
                    project: None,
                    effective_on: None,
                    known_at: None,
                    limit: 16,
                    remaining_tokens: 6_000,
                },
            )
            .unwrap();
        let relevant: BTreeSet<_> = case
            .relevant
            .iter()
            .filter_map(|key| {
                fixture
                    .sources
                    .get(key)
                    .map(|source| source.item.to_string())
            })
            .collect();
        if lexical
            .ids
            .iter()
            .any(|id| relevant.iter().any(|item| id.contains(item)))
            || lexical.sources.iter().any(|id| {
                case.relevant.iter().any(|key| {
                    fixture.sources.get(key).is_some_and(|source| {
                        id.contains(source.note.as_str()) || id.contains(source.fact.as_str())
                    })
                })
            })
        {
            lexical_hits += 1;
        }
        if page.rows.iter().any(|row| {
            relevant.contains(&row.canonical_id)
                || row.source_ids.iter().any(|id| {
                    case.relevant.iter().any(|key| {
                        fixture.sources.get(key).is_some_and(|source| {
                            id == source.note.as_str() || id == source.fact.as_str()
                        })
                    })
                })
        }) {
            search_hits += 1;
        }
    }
    assert!(n > 0, "held-out paraphrase cases missing");
    println!(
        "held-out paraphrase sample n={n} lexical_hits={lexical_hits} search_hits={search_hits}"
    );
    if search_hits < lexical_hits {
        println!("semantic/shared search did not beat lexical on this small sample; keeping lexical fallback");
    }
}
