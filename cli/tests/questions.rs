use chrono::DateTime;
use pith_core::entities::{EntityKind, EntityOp, EntityRecord, Registry, Resolution};
use pith_core::ids::{BatchId, EntityId, FactId, NoteId};
use pith_core::kb::Kb;
use pith_core::records::*;
use pith_core::store;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn questions_reads_one_choice_per_question() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("kb");
    let kb = Kb::init(&root, "Minh", &[]).unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let ent = |id: &str, kind, name: &str| EntityRecord {
        batch: BatchId::new("b0"),
        op: EntityOp::Create { id: EntityId::new(id), kind, name: name.into() },
        status: Status::Confirmed,
        at,
    };
    let fact = Fact {
        id: FactId::new("f1"),
        note: NoteId::new("n1"),
        batch: BatchId::new("b1"),
        body: FactBody::Item {
            op: ItemOp::Assign,
            item: EntityId::new("item/abc-1506"),
            to: Some(EntityId::new("person/nhật-khoa")),
            to_status: None,
            due: None,
            project: None,
            text: None,
        },
        when: None,
        when_text: None,
        quote: "Khoa takes ABC-1506".into(),
        speaker: None,
        status: Status::Unconfirmed,
        doubts: vec![Doubt::AmbiguousEntity],
        by: "t".into(),
        at,
    };
    let ents = [
        ent("person/nhật-khoa", EntityKind::Person, "Nhật Khoa"),
        ent("item/abc-1506", EntityKind::Item, "ABC-1506"),
    ];
    store::append_batch(&kb, &BatchId::new("b0"), &[], &ents, &[], at).unwrap();
    store::append_batch(&kb, &BatchId::new("b1"), &[Record::Fact(fact)], &[], &[], at).unwrap();

    let mut c = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", root.to_str().unwrap(), "questions"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(b"1\n").unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Is \"Khoa\" the same as Nhật Khoa?"), "{text}");
    assert!(text.contains("1) Yes"), "{text}");

    let reg = Registry::from_knowledge(&store::load(&kb).unwrap());
    assert_eq!(reg.resolve(EntityKind::Person, "Khoa"), Resolution::Known(EntityId::new("person/nhật-khoa")));
}

#[test]
fn memory_preview_save_stale_cancel_and_undo() {
    use pith_core::assertions::AssertionSource;
    use pith_core::feedback::{self, MemoryFilter};
    use pith_core::memory::Memory;
    use serde_json::Value;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let note = pith_core::inbox::append(&kb, "Prefer compact lists", at).unwrap();
    let proposal = feedback::propose_preference(&kb, &EntityId::new("person/minh"), None, &note.text,
        vec![AssertionSource { note: note.id, quote: note.text.clone(), fact: None }], at).unwrap();
    feedback::save_assertion(&kb, &proposal).unwrap();

    let run = |args: &[&str], input: &[u8]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pith"))
            .args(["--kb", kb.root.to_str().unwrap(), "memory"]).args(args)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    };
    let read = || Memory::load(&kb).unwrap();
    let id = proposal.id.as_str();
    let found = run(&["list", "--kind", "preference", "--confirmed", "false", "--search", "compact"], b"");
    assert!(found.status.success(), "{:?}", found);
    let entries: Value = serde_json::from_slice(&found.stdout).unwrap();
    assert_eq!(entries[0]["assertion"], id);
    let initial = read().decision_revision();

    let preview = run(&["preview", id], b"");
    assert!(preview.status.success(), "{:?}", preview);
    let preview: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(preview["preview"]["revision"], initial);
    assert_eq!(read().decision_revision(), initial);

    let impossible = run(&["decide", "--revision", &initial, "--candidate", id, "--confirm", id, "--exclude"], b"save\n");
    assert!(!impossible.status.success());
    assert!(String::from_utf8_lossy(&impossible.stderr).contains("nothing saved"));
    assert_eq!(read().decision_revision(), initial);

    let decide = ["decide", "--revision", &initial, "--candidate", id, "--confirm", id];
    let canceled = run(&decide, b"\n");
    assert!(canceled.status.success() && String::from_utf8_lossy(&canceled.stdout).contains("nothing saved"));
    assert_eq!(read().decision_revision(), initial);

    let saved = run(&decide, b"save\n");
    assert!(saved.status.success(), "{:?}", saved);
    let saved = String::from_utf8(saved.stdout).unwrap();
    let batch = saved.lines().last().unwrap();
    let confirmed = read();
    assert!(confirmed.memory_entries(&MemoryFilter::default())[0].confirmed);

    let stale = run(&decide, b"save\n");
    assert!(!stale.status.success() && String::from_utf8_lossy(&stale.stderr).contains("Refresh required"));
    assert_eq!(read().decision_revision(), confirmed.decision_revision());

    let undo = run(&["undo", batch], b"save\n");
    assert!(undo.status.success(), "{:?}", undo);
    assert!(!read().memory_entries(&MemoryFilter::default())[0].confirmed);
    assert_eq!(read().notes.len(), 1);
}

#[test]
fn memory_can_review_an_inferred_entity_without_an_open_question() {
    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    let entity = EntityId::new("item/inferred");
    let batch = pith_core::ids::new_batch_id();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    store::append_batch(&kb, &batch, &[], &[EntityRecord {
        batch: batch.clone(), op: EntityOp::Create { id: entity.clone(), kind: EntityKind::Item, name: "Inferred".into() },
        status: Status::Unconfirmed, at,
    }], &[], at).unwrap();
    let run = |args: &[&str], input: &[u8]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pith"))
            .args(["--kb", kb.root.to_str().unwrap(), "memory"]).args(args)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    };
    let key = "entity:item/inferred";
    let preview = run(&["preview", key], b"");
    assert!(preview.status.success(), "{preview:?}");
    let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let revision = preview["revision"].as_str().unwrap();
    let args = ["registry-decide", key, "--revision", revision, "--action", "confirm"];
    assert!(run(&args, b"cancel\n").status.success());
    assert!(!Registry::from_knowledge(&store::load(&kb).unwrap()).get(&entity).unwrap().confirmed);
    let saved = run(&args, b"save\n");
    assert!(saved.status.success(), "{saved:?}");
    assert!(Registry::from_knowledge(&store::load(&kb).unwrap()).get(&entity).unwrap().confirmed);
}

#[test]
fn identity_preview_discloses_aliases_removed_by_exclusion() {
    use pith_core::feedback::{self, MemoryFilter};
    use pith_core::memory::Memory;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let from = EntityId::new("person/lan-tran");
    let into = EntityId::new("person/lan-nguyen");
    store::append_batch(&kb, &BatchId::new("b0"), &[], &[
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: from.clone(), kind: EntityKind::Person, name: "Lan Tran".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Alias { id: from.clone(), alias: "Lan".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: into.clone(), kind: EntityKind::Person, name: "Lan Nguyen".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Alias { id: into.clone(), alias: "Lan".into() } },
    ], &[], at).unwrap();
    let alias = Memory::load(&kb).unwrap().memory_entries(&MemoryFilter {
        kind: Some("alias".into()), search: Some("Lan".into()), ..Default::default()
    }).into_iter().find(|e| e.key.starts_with("registry-alias:") && e.belief.contains("Lan Tran"))
        .expect("source alias");
    let preview = feedback::registry_preview(&Memory::load(&kb).unwrap(), &alias.key).unwrap();
    feedback::decide_registry(
        &kb, &preview.entry.key, &preview.revision, feedback::RegistryAction::Exclude, at,
    ).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", from.as_str(), into.as_str()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let impact: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(impact["aliases_removed"].as_array().unwrap().iter().any(|alias| alias == "Lan"),
        "CLI preview must disclose the alias the merge removes: {impact}");
}

#[test]
fn identity_preview_discloses_assertion_only_alias_loss() {
    use pith_core::assertions::{Assertion, AssertionBody, AssertionOrigin, VERSION};
    use pith_core::feedback::{self, MemoryFilter};
    use pith_core::ids::new_assertion_id;
    use pith_core::memory::Memory;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let from = EntityId::new("person/lan-tran");
    let into = EntityId::new("person/lan-nguyen");
    store::append_batch(&kb, &BatchId::new("b0"), &[], &[
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: from.clone(), kind: EntityKind::Person, name: "Lan Tran".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Alias { id: from.clone(), alias: "Lan".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: into.clone(), kind: EntityKind::Person, name: "Lan Nguyen".into() } },
    ], &[], at).unwrap();
    feedback::save_assertion(&kb, &Assertion {
        v: VERSION,
        id: new_assertion_id(),
        device: kb.device.clone(),
        batch: BatchId::new("b_alias"),
        at,
        origin: AssertionOrigin::Owner,
        status: Status::Confirmed,
        project: None,
        generated_from: None,
        body: AssertionBody::Alias { subject: into.clone(), value: "Lan".into() },
        valid_from: None,
        valid_until: None,
        sources: vec![],
        depends_on: vec![],
        replaces: vec![],
    }).unwrap();
    let alias = Memory::load(&kb).unwrap().memory_entries(&MemoryFilter {
        kind: Some("alias".into()), search: Some("Lan".into()), ..Default::default()
    }).into_iter().find(|e| e.key.starts_with("registry-alias:") && e.belief.contains("Lan Tran"))
        .expect("source alias");
    let preview = feedback::registry_preview(&Memory::load(&kb).unwrap(), &alias.key).unwrap();
    feedback::decide_registry(
        &kb, &preview.entry.key, &preview.revision, feedback::RegistryAction::Exclude, at,
    ).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", from.as_str(), into.as_str()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let impact: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(impact["aliases_removed"].as_array().unwrap().iter().any(|alias| alias == "Lan"),
        "CLI preview must disclose the assertion-only alias the merge removes: {impact}");
}

#[test]
fn identity_preview_discloses_scoped_alias_loss() {
    use pith_core::assertions::{Assertion, AssertionBody, AssertionOrigin, VERSION};
    use pith_core::feedback::{self, DecisionRequest};
    use pith_core::ids::new_assertion_id;
    use pith_core::memory::Memory;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let from = EntityId::new("person/lan-tran");
    let into = EntityId::new("person/lan-nguyen");
    let harbor = EntityId::new("project/harbor");
    let meadow = EntityId::new("project/meadow");
    store::append_batch(&kb, &BatchId::new("b0"), &[], &[
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: harbor.clone(), kind: EntityKind::Project, name: "Harbor".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: meadow.clone(), kind: EntityKind::Project, name: "Meadow".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: from.clone(), kind: EntityKind::Person, name: "Lan Tran".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: into.clone(), kind: EntityKind::Person, name: "Lan Nguyen".into() } },
    ], &[], at).unwrap();
    let save_alias = |subject: &EntityId, value: &str, project: &EntityId, batch: &str| {
        let assertion = Assertion {
            v: VERSION,
            id: new_assertion_id(),
            device: kb.device.clone(),
            batch: BatchId::new(batch),
            at,
            origin: AssertionOrigin::Owner,
            status: Status::Confirmed,
            project: Some(project.clone()),
            generated_from: None,
            body: AssertionBody::Alias { subject: subject.clone(), value: value.into() },
            valid_from: None,
            valid_until: None,
            sources: vec![],
            depends_on: vec![],
            replaces: vec![],
        };
        feedback::save_assertion(&kb, &assertion).unwrap();
        assertion.id
    };
    save_alias(&into, "Lan", &meadow, "b_meadow_lan");
    save_alias(&into, "Lan", &harbor, "b_harbor_lan");
    let source_lan = save_alias(&from, "Lan", &harbor, "b_source_lan");
    save_alias(&from, "LT", &harbor, "b_source_lt");
    let kept_lt = save_alias(&into, "LT", &harbor, "b_kept_lt");

    let before = Memory::load(&kb).unwrap();
    feedback::decide(&kb, &DecisionRequest {
        expected_revision: before.decision_revision(),
        candidate_ids: vec![source_lan.clone()],
        forget: vec![source_lan],
        exclude: true,
        ..Default::default()
    }, at).unwrap();
    let after_lan = Memory::load(&kb).unwrap();
    feedback::decide(&kb, &DecisionRequest {
        expected_revision: after_lan.decision_revision(),
        candidate_ids: vec![kept_lt.clone()],
        forget: vec![kept_lt],
        exclude: true,
        ..Default::default()
    }, at).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", from.as_str(), into.as_str()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let impact: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let removed = impact["aliases_removed"].as_array().unwrap();
    assert!(removed.iter().any(|alias| alias.as_str().is_some_and(|value| value.contains("Lan"))),
        "CLI preview must disclose Harbor Lan loss even when Meadow still has Lan: {impact}");
    assert!(removed.iter().any(|alias| alias.as_str().is_some_and(|value| value.contains("LT"))),
        "CLI preview must disclose source-side LT lost to the kept exclusion: {impact}");
}

#[test]
fn identity_preview_reports_only_actual_scoped_alias_losses() {
    use pith_core::assertions::{Assertion, AssertionBody, AssertionOrigin, VERSION};
    use pith_core::feedback::{self, DecisionRequest};
    use pith_core::ids::new_assertion_id;
    use pith_core::memory::Memory;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let from = EntityId::new("person/lan-tran");
    let into = EntityId::new("person/lan-nguyen");
    let harbor = EntityId::new("project/harbor");
    let meadow = EntityId::new("project/meadow");
    let other = EntityId::new("project/other");
    store::append_batch(&kb, &BatchId::new("b0"), &[], &[
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: harbor.clone(), kind: EntityKind::Project, name: "Harbor".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: meadow.clone(), kind: EntityKind::Project, name: "Meadow".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: other.clone(), kind: EntityKind::Project, name: "Other".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: from.clone(), kind: EntityKind::Person, name: "Lan Tran".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: into.clone(), kind: EntityKind::Person, name: "Lan Nguyen".into() } },
    ], &[], at).unwrap();
    let save_alias = |subject: &EntityId, value: &str, project: &EntityId, batch: &str| {
        let assertion = Assertion {
            v: VERSION,
            id: new_assertion_id(),
            device: kb.device.clone(),
            batch: BatchId::new(batch),
            at,
            origin: AssertionOrigin::Owner,
            status: Status::Confirmed,
            project: Some(project.clone()),
            generated_from: None,
            body: AssertionBody::Alias { subject: subject.clone(), value: value.into() },
            valid_from: None,
            valid_until: None,
            sources: vec![],
            depends_on: vec![],
            replaces: vec![],
        };
        feedback::save_assertion(&kb, &assertion).unwrap();
        assertion.id
    };
    save_alias(&into, "Lan", &meadow, "b_meadow_lan");
    save_alias(&into, "Lan", &harbor, "b_harbor_lan");
    let source_lan = save_alias(&from, "Lan", &harbor, "b_source_lan");
    let before = Memory::load(&kb).unwrap();
    feedback::decide(&kb, &DecisionRequest {
        expected_revision: before.decision_revision(),
        candidate_ids: vec![source_lan.clone()],
        forget: vec![source_lan],
        exclude: true,
        ..Default::default()
    }, at).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", from.as_str(), into.as_str()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let impact: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let removed = impact["aliases_removed"].as_array().unwrap();
    assert!(removed.iter().any(|alias| alias.as_str() == Some("Lan in Harbor")),
        "CLI preview must disclose the Harbor-scoped loss: {impact}");
    assert!(!removed.iter().any(|alias| alias.as_str() == Some("Lan")),
        "CLI preview must not report a bare Lan removal while Meadow still has Lan: {impact}");

    let project = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", meadow.as_str(), other.as_str()])
        .output()
        .unwrap();
    assert!(project.status.success(), "{project:?}");
    let project_impact: serde_json::Value = serde_json::from_slice(&project.stdout).unwrap();
    let project_removed = project_impact["aliases_removed"].as_array().unwrap();
    assert!(!project_removed.iter().any(|alias| alias.as_str().is_some_and(|value| value.contains("Lan"))),
        "CLI project-merge preview must not treat a surviving scoped alias as removed: {project_impact}");
}

fn backdate_init_writes(kb: &Kb, day: chrono::NaiveDate) {
    let today = chrono::Local::now().date_naive().to_string();
    let replacement = day.to_string();
    fn rewrite(path: &std::path::Path, today: &str, replacement: &str) {
        if path.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                rewrite(&entry.unwrap().path(), today, replacement);
            }
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            let text = std::fs::read_to_string(path).unwrap();
            std::fs::write(path, text.replace(today, replacement)).unwrap();
        }
    }
    rewrite(&kb.facts_root(), &today, &replacement);
}

fn cli_merge(kb: &Kb, from: &EntityId, into: &EntityId, revision: &str) -> std::process::Output {
    let mut merge = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "merge", from.as_str(), into.as_str(),
            "--revision", revision])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    merge.stdin.take().unwrap().write_all(b"save\n").unwrap();
    merge.wait_with_output().unwrap()
}

#[test]
fn identity_merge_rejects_preview_from_a_previous_projection_day() {
    use pith_core::assertions::{Assertion, AssertionBody, AssertionOrigin, VERSION};
    use pith_core::feedback;
    use pith_core::ids::new_assertion_id;
    use pith_core::memory::Memory;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let seed_day = chrono::Local::now().date_naive().pred_opt().expect("yesterday");
    backdate_init_writes(&kb, seed_day);
    let at = DateTime::parse_from_rfc3339(&format!("{seed_day}T09:00:00+07:00")).unwrap();
    let from = EntityId::new("person/lan-tran");
    let into = EntityId::new("person/lan-nguyen");
    let child = EntityId::new("item/payment-retry");
    let parent = EntityId::new("item/voucher-feature");
    store::append_batch(&kb, &BatchId::new("b0"), &[], &[
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: from.clone(), kind: EntityKind::Person, name: "Lan Tran".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: into.clone(), kind: EntityKind::Person, name: "Lan Nguyen".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: child.clone(), kind: EntityKind::Item, name: "Payment retry".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: parent.clone(), kind: EntityKind::Item, name: "Voucher feature".into() } },
    ], &[], at).unwrap();
    let live_day = pith_core::relationships::projection_day(&Memory::load(&kb).unwrap().k);
    assert_eq!(live_day, seed_day, "CLI rollover needs a projection day before today");
    let link = Assertion {
        v: VERSION,
        id: new_assertion_id(),
        device: kb.device.clone(),
        batch: BatchId::new("b_link"),
        at,
        origin: AssertionOrigin::Owner,
        status: Status::Confirmed,
        project: None,
        generated_from: None,
        body: AssertionBody::RelatedTo { from: child, to: parent },
        valid_from: None,
        valid_until: Some(live_day),
        sources: vec![],
        depends_on: vec![],
        replaces: vec![],
    };
    feedback::save_assertion(&kb, &link).unwrap();
    let evening = DateTime::parse_from_rfc3339(&format!("{live_day}T23:50:00+07:00")).unwrap();
    let stale = Memory::load(&kb).unwrap().identity_impact_at(&from, &into, evening).unwrap();
    let output = cli_merge(&kb, &from, &into, &stale.revision);
    assert!(!output.status.success(),
        "CLI Save must fail closed when the reviewed preview is from a previous projection day: {output:?}");
    let after = Memory::load(&kb).unwrap();
    assert_eq!(after.reg.get(&from).map(|e| e.id.clone()), Some(from.clone()),
        "a rejected CLI merge must write nothing");

    let preview = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", from.as_str(), into.as_str()])
        .output()
        .unwrap();
    assert!(preview.status.success(), "{preview:?}");
    let impact: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let revision = impact["revision"].as_str().expect("preview revision");
    let saved = cli_merge(&kb, &from, &into, revision);
    assert!(saved.status.success(),
        "same-day CLI preview and Save with unchanged impact must succeed: {saved:?}");
    assert_eq!(Memory::load(&kb).unwrap().reg.get(&from).map(|e| e.id.clone()), Some(into.clone()),
        "same-day CLI Save applies the reviewed merge");
}

#[test]
fn identity_preview_discloses_third_party_alias_loss() {
    use pith_core::assertions::{Assertion, AssertionBody, AssertionOrigin, VERSION};
    use pith_core::feedback::{self, DecisionRequest};
    use pith_core::ids::new_assertion_id;
    use pith_core::memory::Memory;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let person = EntityId::new("person/lan-nguyen");
    let harbor = EntityId::new("project/harbor");
    let meadow = EntityId::new("project/meadow");
    store::append_batch(&kb, &BatchId::new("b0"), &[], &[
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: harbor.clone(), kind: EntityKind::Project, name: "Harbor".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: meadow.clone(), kind: EntityKind::Project, name: "Meadow".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: person.clone(), kind: EntityKind::Person, name: "Lan Nguyen".into() } },
    ], &[], at).unwrap();
    let save_alias = |project: &EntityId, batch: &str| {
        let assertion = Assertion {
            v: VERSION,
            id: new_assertion_id(),
            device: kb.device.clone(),
            batch: BatchId::new(batch),
            at,
            origin: AssertionOrigin::Owner,
            status: Status::Confirmed,
            project: Some(project.clone()),
            generated_from: None,
            body: AssertionBody::Alias { subject: person.clone(), value: "Lan".into() },
            valid_from: None,
            valid_until: None,
            sources: vec![],
            depends_on: vec![],
            replaces: vec![],
        };
        feedback::save_assertion(&kb, &assertion).unwrap();
        assertion.id
    };
    save_alias(&meadow, "b_meadow_lan");
    let harbor_alias = save_alias(&harbor, "b_harbor_lan");
    let before = Memory::load(&kb).unwrap();
    feedback::decide(&kb, &DecisionRequest {
        expected_revision: before.decision_revision(),
        candidate_ids: vec![harbor_alias.clone()],
        forget: vec![harbor_alias],
        exclude: true,
        ..Default::default()
    }, at).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", harbor.as_str(), meadow.as_str()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let impact: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let removed = impact["aliases_removed"].as_array().unwrap();
    assert!(removed.iter().any(|alias| alias.as_str().is_some_and(|value| value.contains("Lan"))),
        "CLI preview must disclose Lan lost from a third-party identity: {impact}");
}

#[test]
fn identity_preview_keeps_folded_alias_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let from = EntityId::new("person/lan-tran");
    let into = EntityId::new("person/lan-nguyen");
    store::append_batch(&kb, &BatchId::new("b0"), &[], &[
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: from.clone(), kind: EntityKind::Person, name: "Lan Tran".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Alias { id: from.clone(), alias: "LAN".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: into.clone(), kind: EntityKind::Person, name: "Lan Nguyen".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Alias { id: into.clone(), alias: "Lan".into() } },
    ], &[], at).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", from.as_str(), into.as_str()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let impact: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let removed = impact["aliases_removed"].as_array().unwrap();
    assert!(!removed.iter().any(|alias| alias.as_str() == Some("LAN") || alias.as_str() == Some("Lan")),
        "CLI preview must not report a fold-equivalent spelling as lost: {impact}");
}

#[test]
fn identity_preview_discloses_source_canonical_name_loss() {
    use pith_core::feedback::{self, MemoryFilter};
    use pith_core::memory::Memory;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-11T09:00:00+07:00").unwrap();
    let from = EntityId::new("person/lan-tran");
    let into = EntityId::new("person/lan-nguyen");
    store::append_batch(&kb, &BatchId::new("b0"), &[], &[
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: from.clone(), kind: EntityKind::Person, name: "Lan Tran".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: into.clone(), kind: EntityKind::Person, name: "Lan Nguyen".into() } },
        EntityRecord { batch: BatchId::new("b0"), at, status: Status::Confirmed,
            op: EntityOp::Alias { id: into.clone(), alias: "Lan Tran".into() } },
    ], &[], at).unwrap();
    let alias = Memory::load(&kb).unwrap().memory_entries(&MemoryFilter {
        kind: Some("alias".into()), search: Some("Lan Tran".into()), ..Default::default()
    }).into_iter().find(|e| e.key.starts_with("registry-alias:") && e.belief.contains("Lan Nguyen"))
        .expect("kept identity alias");
    let preview = feedback::registry_preview(&Memory::load(&kb).unwrap(), &alias.key).unwrap();
    feedback::decide_registry(
        &kb, &preview.entry.key, &preview.revision, feedback::RegistryAction::Exclude, at,
    ).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "memory", "identity-preview", from.as_str(), into.as_str()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let impact: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let removed = impact["aliases_removed"].as_array().unwrap();
    assert!(removed.iter().any(|alias| alias.as_str() == Some("Lan Tran")),
        "CLI preview must disclose the source canonical name the merge makes unusable: {impact}");
}

#[test]
fn questions_cli_labels_retracted_excerpts_historical() {
    use pith_core::assertions::{Assertion, AssertionBody, AssertionOrigin, AssertionSource, VERSION};
    use pith_core::feedback;
    use pith_core::ids::new_assertion_id;
    use pith_core::memory::Memory;

    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let at = DateTime::parse_from_rfc3339("2026-12-12T10:00:00+07:00").unwrap();
    let harbor = EntityId::new("project/harbor");
    let child = EntityId::new("item/payment-retry");
    let parent = EntityId::new("item/voucher-feature");
    let seed_note = pith_core::inbox::append(&kb, "Payment retry and Voucher feature are in Harbor.", at).unwrap();
    let item_fact = |fid: &str, id: &EntityId| Fact {
        id: FactId::new(fid),
        note: seed_note.id.clone(),
        batch: BatchId::new("b_seed"),
        body: FactBody::Item {
            op: ItemOp::Create, item: id.clone(), to: None, to_status: None, due: None,
            project: Some(harbor.clone()), text: None,
        },
        when: None, when_text: None, quote: seed_note.text.clone(), speaker: None,
        status: Status::Confirmed, doubts: vec![], by: "model".into(), at,
    };
    store::append_batch(&kb, &BatchId::new("b_seed"), &[
        Record::Fact(item_fact("f_cli_child", &child)),
        Record::Fact(item_fact("f_cli_parent", &parent)),
    ], &[
        EntityRecord { batch: BatchId::new("b_seed"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: harbor.clone(), kind: EntityKind::Project, name: "Harbor".into() } },
        EntityRecord { batch: BatchId::new("b_seed"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: child.clone(), kind: EntityKind::Item, name: "Payment retry".into() } },
        EntityRecord { batch: BatchId::new("b_seed"), at, status: Status::Confirmed,
            op: EntityOp::Create { id: parent.clone(), kind: EntityKind::Item, name: "Voucher feature".into() } },
    ], &[FiledLine { note: seed_note.id.clone(), batch: BatchId::new("b_seed"), outcome: Outcome::Filed, at }], at).unwrap();

    let first_at = at + chrono::Duration::seconds(1);
    let first_note = pith_core::inbox::append(&kb, "Payment retry is part of Voucher feature", first_at).unwrap();
    let first_fact = Fact {
        id: FactId::new("f_cli_first"), note: first_note.id.clone(), batch: BatchId::new("b_first"),
        body: FactBody::Item {
            op: ItemOp::Status, item: child.clone(), to: None,
            to_status: Some(ItemStatus::Open), due: None, project: Some(harbor.clone()), text: None,
        },
        when: None, when_text: None, quote: first_note.text.clone(), speaker: None,
        status: Status::Confirmed, doubts: vec![], by: "model".into(), at: first_at,
    };
    store::append_batch(&kb, &BatchId::new("b_first"), &[Record::Fact(first_fact.clone())], &[],
        &[FiledLine { note: first_note.id.clone(), batch: BatchId::new("b_first"), outcome: Outcome::Filed, at: first_at }],
        first_at).unwrap();

    let second_at = at + chrono::Duration::seconds(2);
    let second_note = pith_core::inbox::append(&kb, "Payment retry still belongs to Voucher feature", second_at).unwrap();
    let second_fact = Fact {
        id: FactId::new("f_cli_second"), note: second_note.id.clone(), batch: BatchId::new("b_second"),
        body: FactBody::Item {
            op: ItemOp::Status, item: child.clone(), to: None,
            to_status: Some(ItemStatus::Open), due: None, project: Some(harbor.clone()), text: None,
        },
        when: None, when_text: None, quote: second_note.text.clone(), speaker: None,
        status: Status::Confirmed, doubts: vec![], by: "model".into(), at: second_at,
    };
    store::append_batch(&kb, &BatchId::new("b_second"), &[Record::Fact(second_fact.clone())], &[],
        &[FiledLine { note: second_note.id.clone(), batch: BatchId::new("b_second"), outcome: Outcome::Filed, at: second_at }],
        second_at).unwrap();

    let proposal = Assertion {
        v: VERSION,
        id: new_assertion_id(),
        device: kb.device.clone(),
        batch: BatchId::new("b_link"),
        at: second_at,
        origin: AssertionOrigin::Inference,
        status: Status::Unconfirmed,
        project: Some(harbor.clone()),
        generated_from: None,
        body: AssertionBody::PartOf { from: child, to: parent },
        valid_from: None,
        valid_until: None,
        sources: vec![
            AssertionSource { note: first_note.id.clone(), fact: Some(first_fact.id.clone()), quote: first_note.text.clone() },
            AssertionSource { note: second_note.id.clone(), fact: Some(second_fact.id.clone()), quote: second_note.text.clone() },
        ],
        depends_on: vec![],
        replaces: vec![],
    };
    feedback::save_assertion(&kb, &proposal).unwrap();

    let retract_at = at + chrono::Duration::seconds(3);
    store::append_batch(&kb, &BatchId::new("b_retract"), &[Record::Correction(Correction {
        id: FactId::new("c_cli_retract"),
        batch: BatchId::new("b_retract"),
        op: CorrectionOp::Retract { fact: first_fact.id.clone() },
        source: CorrectionSource::Owner,
        status: Status::Confirmed,
        resolves: None,
        at: retract_at,
    })], &[], &[], retract_at).unwrap();

    let loaded = Memory::load(&kb).unwrap();
    let question = pith_core::questions::derive(&loaded.k, &loaded.reg, &loaded.st)
        .into_iter().find(|q| q.link.is_some())
        .expect("open parent-link question");
    let excerpts = &question.link.as_ref().unwrap().candidates[0].excerpts;
    assert!(excerpts.iter().any(|e| e.quote == first_note.text && e.historical),
        "core Questions must mark the retracted quote historical: {excerpts:?}");

    let mut child_proc = Command::new(env!("CARGO_BIN_EXE_pith"))
        .args(["--kb", kb.root.to_str().unwrap(), "questions"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child_proc.stdin.take().unwrap().write_all(b"\n").unwrap();
    let out = child_proc.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(&format!("Historical: “{}”", first_note.text))
        || text.contains(&format!("Historical: \"{}\"", first_note.text)),
        "CLI Questions must label the retracted excerpt historical: {text}");
    assert!(text.contains(&second_note.text),
        "CLI Questions must still print the remaining live source: {text}");
    assert!(!text.contains(&format!("       “{}”", first_note.text)),
        "CLI Questions must not print a retracted quote as a current excerpt: {text}");
}
