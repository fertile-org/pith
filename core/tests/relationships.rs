mod common;

use pith_core::{
    assertions::{
        Assertion, AssertionBody, AssertionOrigin, AssertionSource, DecisionAction, VERSION,
    },
    filer, git,
    ids::{new_assertion_id, new_batch_id, new_fact_id, BatchId, EntityId},
    inbox::{self, Note},
    index,
    kb::Kb,
    memory,
    records::{Fact, FactBody, FiledLine, Outcome, Record, Status},
    store, views,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[test]
fn stale_writer() {
    let (_dir, kb) = common::setup();
    let facts = store::load(&kb).unwrap();
    let notes = inbox::read_all(&kb).unwrap();
    let marker = kb.facts_root().join("FORMAT");
    std::fs::write(&marker, "999\n").unwrap();
    assert!(Kb::open(&kb.root).is_err());
    assert!(inbox::append(&kb, "stale writer", common::t0()).is_err());
    assert!(kb.add_owner_aliases(&["unsafe".into()]).is_err());
    std::fs::remove_file(marker).unwrap();
    assert_eq!(store::load(&kb).unwrap(), facts);
    assert_eq!(inbox::read_all(&kb).unwrap(), notes);
}

#[test]
fn future_format_refuses_all_writes_from_a_stale_handle() {
    let (_dir, kb) = common::setup();
    common::add(&kb, "Original inbox note", common::t0());
    let before = memory::Memory::shared(&kb).unwrap();
    let marker = kb.facts_root().join("FORMAT");
    fs::write(&marker, "3\n").unwrap();
    let original = tree_snapshot(&kb.root);

    let Err(error) = Kb::open(&kb.root) else {
        panic!("opened an unsupported knowledge format");
    };
    assert!(error.to_string().contains("Upgrade Pith"));
    assert!(inbox::append(&kb, "Rejected note", common::t0()).is_err());
    assert!(kb.add_owner_aliases(&["Rejected alias".into()]).is_err());
    let batch = pith_core::ids::new_batch_id();
    assert!(store::append_batch(&kb, &batch, &[], &[], &[], common::t0()).is_err());
    assert!(filer::rebuild(&kb).is_err());
    assert!(filer::acquire_worker_lock(&kb).is_err());
    assert!(filer::after_write(&kb, "Rejected write").is_err());
    assert!(git::commit(&kb.root, "Rejected commit").is_err());
    assert!(index::rebuild(&kb, &before.k, &before.notes, &before.st).is_err());
    assert!(index::refresh_locked(&kb, &before.k, &before.notes, &before.st).is_err());
    assert!(index::append_locked(&kb, &before, &before).is_err());
    assert!(memory::consistent(&kb).is_err());
    assert!(views::write_all(&kb, &before.st, &before.reg, &before.notes).is_err());

    assert_eq!(tree_snapshot(&kb.root), original);
}

#[test]
fn marker_accepts_one_and_propagates_read_errors() {
    let (_dir, kb) = common::setup();
    let marker = kb.facts_root().join("FORMAT");

    fs::write(&marker, "1\n").unwrap();
    Kb::open(&kb.root).unwrap();
    inbox::append(&kb, "Format one", common::t0()).unwrap();
    git::commit(&kb.root, "Format one").unwrap();
    let output = std::process::Command::new("git")
        .args(["show", "HEAD:facts/FORMAT"])
        .current_dir(&kb.root)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"1\n");

    fs::remove_file(&marker).unwrap();
    fs::create_dir(&marker).unwrap();
    let error = inbox::append(&kb, "Rejected note", common::t0()).unwrap_err();
    let cause = error.downcast_ref::<std::io::Error>().unwrap();
    assert_ne!(cause.kind(), std::io::ErrorKind::NotFound);
    assert!(error
        .to_string()
        .contains(marker.to_string_lossy().as_ref()));
}

#[test]
fn concurrent_owner_alias_appends_deduplicate() {
    let (_dir, kb) = common::setup();
    let start = std::sync::Barrier::new(2);
    let mut counts = std::thread::scope(|scope| {
        let add = || {
            start.wait();
            kb.add_owner_aliases(&["Concurrent alias".into()]).unwrap()
        };
        let first = scope.spawn(add);
        let second = scope.spawn(add);
        [first.join().unwrap(), second.join().unwrap()]
    });
    counts.sort();
    assert_eq!(counts, [0, 1]);
}

fn tree_snapshot(root: &Path) -> BTreeMap<PathBuf, Option<[u8; 32]>> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if entry.file_type().unwrap().is_dir() {
                entries.insert(relative, None);
                pending.push(path);
            } else {
                let bytes = fs::read(path).unwrap();
                entries.insert(relative, Some(Sha256::digest(bytes).into()));
            }
        }
    }
    entries
}

fn format_two(kb: &Kb) {
    fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
}

fn source(note: &Note, fact: Option<&Fact>) -> AssertionSource {
    AssertionSource {
        note: note.id.clone(),
        fact: fact.map(|f| f.id.clone()),
        quote: note.text.clone(),
    }
}

fn claim(kb: &Kb, batch: &BatchId, sources: Vec<AssertionSource>) -> Assertion {
    Assertion {
        v: VERSION,
        id: new_assertion_id(),
        device: kb.device.clone(),
        batch: batch.clone(),
        at: common::t0(),
        origin: AssertionOrigin::Inference,
        status: Status::Unconfirmed,
        project: Some(EntityId::new("project/topup")),
        generated_from: None,
        body: AssertionBody::PartOf {
            from: EntityId::new("item/ui"),
            to: EntityId::new("item/voucher"),
        },
        valid_from: None,
        valid_until: None,
        sources,
        depends_on: vec![],
        replaces: vec![],
    }
}

fn decision(kb: &Kb, target: &Assertion, action: DecisionAction) -> Assertion {
    let mut decision = claim(kb, &new_batch_id(), vec![]);
    decision.origin = AssertionOrigin::Owner;
    decision.status = Status::Confirmed;
    decision.body = AssertionBody::Decision {
        action,
        targets: vec![target.id.clone()],
        predecessor_heads: vec![],
        exclusion: None,
    };
    decision
}

fn store_claim(kb: &Kb, assertion: &Assertion) -> anyhow::Result<()> {
    store::append_batch_with_assertions(
        kb,
        &assertion.batch,
        &[],
        &[],
        &[],
        std::slice::from_ref(assertion),
        assertion.at,
    )
}

fn log_path(kb: &Kb) -> PathBuf {
    kb.facts_dir().join("memory.jsonl")
}

fn simulate_synced_line(kb: &Kb, line: &impl serde::Serialize) {
    append_test_line(&log_path(kb), line);
}

fn simulate_synced_end_marker(kb: &Kb, batch: &BatchId) {
    fs::create_dir_all(kb.facts_dir()).unwrap();
    append_test_line(
        &kb.facts_dir().join("filed.jsonl"),
        &json!({"kind":"batch_end", "batch":batch, "at":common::t0()}),
    );
}

fn append_test_line(path: &Path, line: &impl serde::Serialize) {
    let mut log = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .unwrap();
    writeln!(log, "{}", serde_json::to_string(line).unwrap()).unwrap();
}

fn fact(batch: &BatchId, note: &Note) -> Fact {
    Fact {
        id: new_fact_id(),
        note: note.id.clone(),
        batch: batch.clone(),
        body: FactBody::Note { tags: vec![] },
        when: None,
        when_text: None,
        quote: note.text.clone(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "model".into(),
        at: common::t0(),
    }
}

fn filing(batch: &BatchId, note: &Note, outcome: Outcome) -> FiledLine {
    FiledLine {
        note: note.id.clone(),
        batch: batch.clone(),
        outcome,
        at: common::t0(),
    }
}

#[test]
fn assertion_writes_require_opt_in_and_verified_provenance() {
    let (_dir, kb) = common::setup();
    let note = common::add(&kb, "Voucher UI", common::t0());
    let proposal = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    let snapshot = tree_snapshot(&kb.root);
    assert!(store_claim(&kb, &proposal).is_err());
    assert_eq!(tree_snapshot(&kb.root), snapshot);

    format_two(&kb);
    Kb::open(&kb.root).unwrap();
    let mut forged = proposal.clone();
    forged.sources[0].quote = "voucher UI".into();
    assert!(
        store_claim(&kb, &forged).is_err(),
        "verbatim evidence preserves case"
    );
    forged.sources[0].quote = note.text.clone();
    forged.sources[0].fact = Some(new_fact_id());
    assert!(
        store_claim(&kb, &forged).is_err(),
        "a fact reference must resolve"
    );
    forged.sources[0].fact = None;
    forged.body = AssertionBody::PartOf {
        from: EntityId::new("a_invalid"),
        to: EntityId::new("item/voucher"),
    };
    assert!(
        store_claim(&kb, &forged).is_err(),
        "endpoints must be entities"
    );
    assert!(!log_path(&kb).exists());

    store_claim(&kb, &proposal).unwrap();
    assert_eq!(store::load(&kb).unwrap().assertions, [proposal.clone()]);
    let owner = decision(&kb, &proposal, DecisionAction::Confirm);
    let mut spoofed_owner = owner.clone();
    spoofed_owner.origin = AssertionOrigin::Extraction;
    spoofed_owner.generated_from = Some(note.id.clone());
    spoofed_owner.sources = vec![source(&note, None)];
    assert!(store::append_batch_with_assertions(
        &kb,
        &spoofed_owner.batch,
        &[],
        &[],
        &[filing(&spoofed_owner.batch, &note, Outcome::NoFacts)],
        std::slice::from_ref(&spoofed_owner),
        common::t0(),
    )
    .is_err());
    let reversal_of_claim = decision(&kb, &proposal, DecisionAction::Reverse);
    assert!(store_claim(&kb, &reversal_of_claim).is_err());
    store_claim(&kb, &owner).unwrap();
    store_claim(&kb, &decision(&kb, &owner, DecisionAction::Reverse)).unwrap();
    assert_eq!(store::load(&kb).unwrap().assertions.len(), 3);
}

#[test]
fn owner_decision_dependencies_must_already_be_recorded() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "Voucher UI", common::t0());
    let proposal = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    store_claim(&kb, &proposal).unwrap();

    let first = decision(&kb, &proposal, DecisionAction::Confirm);
    let mut reversal = decision(&kb, &first, DecisionAction::Reverse);
    reversal.batch = first.batch.clone();
    let before = tree_snapshot(&kb.root);
    assert!(store::append_batch_with_assertions(
        &kb,
        &first.batch,
        &[],
        &[],
        &[],
        &[first.clone(), reversal.clone()],
        common::t0(),
    )
    .is_err());
    assert_eq!(tree_snapshot(&kb.root), before);

    let mut rejected = decision(&kb, &proposal, DecisionAction::Reject);
    let AssertionBody::Decision {
        predecessor_heads, ..
    } = &mut rejected.body
    else {
        unreachable!()
    };
    predecessor_heads.push(proposal.id.clone());
    assert!(
        store_claim(&kb, &rejected).is_err(),
        "a predecessor head must be a decision"
    );
    let AssertionBody::Decision {
        predecessor_heads, ..
    } = &mut rejected.body
    else {
        unreachable!()
    };
    *predecessor_heads = vec![first.id.clone()];
    rejected.batch = first.batch.clone();
    assert!(store::append_batch_with_assertions(
        &kb,
        &first.batch,
        &[],
        &[],
        &[],
        &[first.clone(), rejected.clone()],
        common::t0(),
    )
    .is_err());
    assert_eq!(tree_snapshot(&kb.root), before);

    store_claim(&kb, &first).unwrap();
    rejected.batch = new_batch_id();
    store_claim(&kb, &rejected).unwrap();
    reversal.batch = new_batch_id();
    store_claim(&kb, &reversal).unwrap();
}

#[test]
fn synced_decision_dependencies_cannot_reference_the_same_batch() {
    for action in [DecisionAction::Reverse, DecisionAction::Reject] {
        let (_dir, kb) = common::setup();
        format_two(&kb);
        let note = common::add(&kb, "Voucher UI", common::t0());
        let proposal = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
        store_claim(&kb, &proposal).unwrap();

        let first = decision(&kb, &proposal, DecisionAction::Confirm);
        let mut successor = if action == DecisionAction::Reverse {
            decision(&kb, &first, action)
        } else {
            let mut successor = decision(&kb, &proposal, action);
            let AssertionBody::Decision {
                predecessor_heads, ..
            } = &mut successor.body
            else {
                unreachable!();
            };
            predecessor_heads.push(first.id.clone());
            successor
        };
        successor.batch = first.batch.clone();
        simulate_synced_line(&kb, &first);
        simulate_synced_line(&kb, &successor);
        simulate_synced_end_marker(&kb, &first.batch);
        let error = store::load(&kb).unwrap_err();
        assert!(format!("{error:#}").contains("same batch"));
    }
}

#[test]
fn missing_marker_and_failed_filing_quarantine_assertions() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "Voucher UI", common::t0());
    let batch = new_batch_id();
    let mut assertion = claim(&kb, &batch, vec![source(&note, None)]);
    assertion.origin = AssertionOrigin::Extraction;
    assertion.generated_from = Some(note.id.clone());
    let failed = filing(
        &batch,
        &note,
        Outcome::Failed {
            reason: "timeout".into(),
            attempts: 1,
        },
    );
    assert!(store::append_batch_with_assertions(
        &kb,
        &batch,
        &[],
        &[],
        std::slice::from_ref(&failed),
        std::slice::from_ref(&assertion),
        common::t0(),
    )
    .is_err());
    simulate_synced_line(&kb, &assertion);
    store::append_batch_without_end_marker(&kb, &batch, &[], &[], &[failed], common::t0()).unwrap();
    assert!(store::load(&kb).unwrap().assertions.is_empty());
    simulate_synced_end_marker(&kb, &batch);
    assert!(store::load(&kb).unwrap().assertions.is_empty());
}

#[test]
fn an_unfinished_memory_batch_cannot_be_reused() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "Voucher UI", common::t0());
    let original = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    simulate_synced_line(&kb, &original);

    let before = tree_snapshot(&kb.root);
    assert!(
        store_claim(&kb, &original).is_err(),
        "a retry needs a fresh batch ID"
    );
    let mut changed = original.clone();
    changed.body = AssertionBody::Alias {
        subject: EntityId::new("item/ui"),
        value: "Voucher UI".into(),
    };
    assert!(store_claim(&kb, &changed).is_err());
    let remote = Kb {
        root: kb.root.clone(),
        device: "d_other".into(),
    };
    for device in [&kb, &remote] {
        assert!(store::append_batch(device, &original.batch, &[], &[], &[], common::t0()).is_err());
    }
    assert_eq!(tree_snapshot(&kb.root), before);
    assert!(store::load(&kb).unwrap().assertions.is_empty());

    changed.batch = new_batch_id();
    store_claim(&kb, &changed).unwrap();
    assert_eq!(store::load(&kb).unwrap().assertions, [changed]);
}

#[test]
fn an_assertion_batch_cannot_publish_leftover_legacy_rows() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "Voucher UI", common::t0());
    let proposal = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    store_claim(&kb, &proposal).unwrap();

    for interrupted_after in ["fact", "entity", "filed"] {
        let owner = decision(&kb, &proposal, DecisionAction::Confirm);
        let mut records = Vec::new();
        let mut entities = Vec::new();
        let mut filed = Vec::new();
        match interrupted_after {
            "fact" => records.push(Record::Fact(fact(&owner.batch, &note))),
            "entity" => entities.push(
                serde_json::from_value(json!({
                    "batch":owner.batch, "op":"create", "id":"item/ui", "kind":"item",
                    "name":"Voucher UI", "status":"confirmed", "at":common::t0(),
                }))
                .unwrap(),
            ),
            "filed" => filed.push(filing(&owner.batch, &note, Outcome::NoFacts)),
            _ => unreachable!(),
        }
        store::append_batch_without_end_marker(
            &kb,
            &owner.batch,
            &records,
            &entities,
            &filed,
            common::t0(),
        )
        .unwrap();
        let before = tree_snapshot(&kb.root);
        assert!(
            store_claim(&kb, &owner).is_err(),
            "interrupted after {interrupted_after}"
        );
        assert_eq!(tree_snapshot(&kb.root), before);
        assert_eq!(store::load(&kb).unwrap().assertions, [proposal.clone()]);
    }
}

#[test]
fn torn_assertion_is_ignored_only_for_an_identifiable_unfinished_batch() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "Voucher UI", common::t0());
    let assertion = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    let line = serde_json::to_string(&assertion).unwrap();
    let (header, _) = line.split_once(",\"at\":").unwrap();
    fs::write(log_path(&kb), header).unwrap();

    let complete = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    store_claim(&kb, &complete).unwrap();
    assert_eq!(store::load(&kb).unwrap().assertions, [complete]);

    simulate_synced_end_marker(&kb, &assertion.batch);
    assert!(store::load(&kb).is_err());
}

#[test]
fn late_device_winner_revalidates_generating_and_supporting_notes() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let ui = common::add(&kb, "Voucher UI", common::t0());
    let voucher = common::add(&kb, "Voucher feature", common::t0() + common::secs(1));
    let batch = new_batch_id();
    let ui_fact = fact(&batch, &ui);
    let mut extracted = claim(&kb, &batch, vec![source(&ui, Some(&ui_fact))]);
    extracted.origin = AssertionOrigin::Extraction;
    extracted.generated_from = Some(ui.id.clone());
    store::append_batch_with_assertions(
        &kb,
        &batch,
        &[Record::Fact(ui_fact.clone())],
        &[],
        &[filing(&batch, &ui, Outcome::Filed)],
        std::slice::from_ref(&extracted),
        common::t0(),
    )
    .unwrap();

    let mut supported = claim(
        &kb,
        &new_batch_id(),
        vec![
            source(&ui, Some(&ui_fact)),
            source(&voucher, None),
            source(&voucher, None),
        ],
    );
    store_claim(&kb, &supported).unwrap();
    assert_eq!(supported.independent_supports().len(), 2);
    supported.id = new_assertion_id();
    supported.batch = new_batch_id();
    supported.sources.remove(0);
    store_claim(&kb, &supported).unwrap();

    let before = memory::Memory::shared(&kb).unwrap();
    assert_eq!(before.k.assertions.len(), 3);
    let remote = Kb {
        root: kb.root.clone(),
        device: "d_other".into(),
    };
    let winner = new_batch_id();
    let winning_fact = fact(&winner, &ui);
    store::append_batch(
        &remote,
        &winner,
        &[Record::Fact(winning_fact)],
        &[],
        &[filing(&winner, &ui, Outcome::Filed)],
        common::t0() - common::secs(1),
    )
    .unwrap();
    let after = memory::Memory::shared(&kb).unwrap();
    assert_eq!(after.k.assertions, [supported]);
    filer::rebuild(&kb).unwrap();
    let replay =
        memory::Memory::from_parts(inbox::read_all(&kb).unwrap(), store::load(&kb).unwrap());
    assert_eq!(after.k.assertions, replay.k.assertions);
    assert_eq!(after.st, replay.st);
}

#[test]
fn assertion_history_fails_closed_when_completed_data_is_unsupported_or_corrupt() {
    for issue in [
        "version",
        "device",
        "endpoint",
        "foreign_marker",
        "invalid_json",
        "unknown_field",
    ] {
        let (_dir, kb) = common::setup();
        format_two(&kb);
        let note = common::add(&kb, "Voucher UI", common::t0());
        let assertion = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
        let mut wire = serde_json::to_value(&assertion).unwrap();
        match issue {
            "version" => wire["v"] = json!(3),
            "device" => wire["device"] = json!("d_other"),
            "endpoint" => wire["to"] = json!("f_not_an_entity"),
            "unknown_field" => wire["owner"] = json!("forged"),
            _ => (),
        }
        simulate_synced_line(&kb, &wire);
        assert!(store::load(&kb).unwrap().assertions.is_empty());
        let writer = if issue == "foreign_marker" {
            Kb {
                root: kb.root.clone(),
                device: "d_other".into(),
            }
        } else {
            kb.clone()
        };
        simulate_synced_end_marker(&writer, &assertion.batch);
        if issue == "invalid_json" {
            fs::write(log_path(&kb), "{broken").unwrap();
        }
        assert!(store::load(&kb).is_err(), "{issue}");
    }
}

#[test]
fn same_id_replay_deduplicates_and_detects_conflicting_offsets() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "Voucher UI", common::t0());
    let assertion = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    store_claim(&kb, &assertion).unwrap();
    simulate_synced_line(&kb, &assertion);
    assert_eq!(store::load(&kb).unwrap().assertions, [assertion.clone()]);

    let mut changed = assertion.clone();
    changed.at = assertion
        .at
        .with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
    assert_eq!(
        assertion.at, changed.at,
        "same instant with different offsets"
    );
    simulate_synced_line(&kb, &changed);
    let error = store::load(&kb).unwrap_err();
    assert!(format!("{error:#}").contains("conflicting memory assertion ID"));
}

#[test]
fn alias_rewrite_and_timestamp_offset_invalidate_cache_and_index() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "Voucher UI", common::t0());
    let mut alias = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    alias.body = AssertionBody::Alias {
        subject: EntityId::new("item/ui"),
        value: "Voucher UI".into(),
    };
    store_claim(&kb, &alias).unwrap();
    for changed in [
        Assertion {
            at: alias
                .at
                .with_timezone(&chrono::FixedOffset::east_opt(0).unwrap()),
            ..alias.clone()
        },
        Assertion {
            body: AssertionBody::Alias {
                subject: EntityId::new("item/ui"),
                value: "Payment UI".into(),
            },
            ..alias
        },
    ] {
        let (before, _) = memory::consistent(&kb).unwrap();
        fs::write(
            log_path(&kb),
            format!("{}\n", serde_json::to_string(&changed).unwrap()),
        )
        .unwrap();
        let incremental = memory::Memory::shared(&kb).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&before, &incremental));
        assert!(index::Index::checked(&kb, &incremental.k, &incremental.notes).is_err());
        let (refreshed, _) = memory::consistent(&kb).unwrap();
        assert_eq!(refreshed.k.assertions[0].id, changed.id);
        assert_eq!(refreshed.k.assertions[0].at.offset(), changed.at.offset());
        assert_eq!(refreshed.k.assertions[0].body, changed.body);
        filer::rebuild(&kb).unwrap();
        let replay =
            memory::Memory::from_parts(inbox::read_all(&kb).unwrap(), store::load(&kb).unwrap());
        assert_eq!(refreshed.k.assertions, replay.k.assertions);
        assert!(index::Index::checked(&kb, &replay.k, &replay.notes).is_ok());
    }
}

fn owner_relationship(kb: &Kb, body: AssertionBody) -> Assertion {
    let mut assertion = claim(kb, &new_batch_id(), vec![]);
    assertion.origin = AssertionOrigin::Owner;
    assertion.status = Status::Confirmed;
    assertion.body = body;
    assertion
}

fn item_id(s: &str) -> EntityId {
    EntityId::new(format!("item/{s}"))
}

fn parent(kb: &Kb, from: &str, to: &str) -> Assertion {
    owner_relationship(
        kb,
        AssertionBody::PartOf {
            from: item_id(from),
            to: item_id(to),
        },
    )
}

#[test]
fn local_parent_selection_is_atomic_and_synced_cycles_are_quarantined() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let first = parent(&kb, "ui", "voucher");
    store_claim(&kb, &first).unwrap();
    let middle = parent(&kb, "voucher", "topup");
    let mut last = parent(&kb, "topup", "ui");
    last.batch = middle.batch.clone();
    let written = fs::read(log_path(&kb)).unwrap();
    let error = store::append_batch_with_assertions(
        &kb,
        &middle.batch,
        &[],
        &[],
        &[],
        &[middle.clone(), last.clone()],
        middle.at,
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("parent cycle"));
    assert_eq!(fs::read(log_path(&kb)).unwrap(), written);

    simulate_synced_line(&kb, &last);
    simulate_synced_line(&kb, &middle);
    simulate_synced_end_marker(&kb, &middle.batch);
    let branch = parent(&kb, "sort", "voucher");
    store_claim(&kb, &branch).unwrap();
    let mem = memory::Memory::load(&kb).unwrap();
    assert_eq!(mem.st.graph.edges.keys().collect::<Vec<_>>(), [&branch.id]);
    assert_eq!(mem.st.graph.conflicts.len(), 1);
    assert_eq!(
        mem.st.graph.conflicts[0].assertions,
        [first.id, middle.id.clone(), last.id].into()
    );

    store_claim(&kb, &decision(&kb, &middle, DecisionAction::Reject)).unwrap();
    let mem = memory::Memory::load(&kb).unwrap();
    assert!(mem.st.graph.conflicts.is_empty());
    assert_eq!(mem.st.graph.edges.len(), 3);
}

#[test]
fn graph_intervals_directions_confirmation_and_reversal() {
    use pith_core::relationships::Graph;
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "Voucher UI", common::t0());
    let inferred = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    let related = owner_relationship(
        &kb,
        AssertionBody::RelatedTo {
            from: item_id("voucher"),
            to: item_id("ui"),
        },
    );
    let mut blocker = owner_relationship(
        &kb,
        AssertionBody::BlockedBy {
            from: item_id("ui"),
            to: None,
            reason: Some("VPN access".into()),
        },
    );
    let first = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
    blocker.valid_until = Some(first);
    let dependency = owner_relationship(
        &kb,
        AssertionBody::DependsOn {
            from: item_id("voucher"),
            to: item_id("ui"),
        },
    );
    let supersedes = owner_relationship(
        &kb,
        AssertionBody::Supersedes {
            from: dependency.id.clone(),
            to: related.id.clone(),
        },
    );
    for a in [&inferred, &related, &blocker, &dependency, &supersedes] {
        store_claim(&kb, a).unwrap();
    }
    let w = memory::Memory::load(&kb).unwrap();
    let graph_at = |w: &memory::Memory, day| Graph::at(&w.k, &w.reg, &w.st.items, day);
    let graph = graph_at(&w, first);
    let ui = item_id("ui");
    assert_eq!(graph.parents(&ui, inferred.project.as_ref()).count(), 0);
    assert_eq!(graph.edges[&related.id].from, ui);
    assert_eq!(graph.edges[&dependency.id].from, item_id("voucher"));
    assert_eq!(
        graph.edges[&blocker.id].reason.as_deref(),
        Some("VPN access")
    );
    assert_eq!(graph.supersessions[&supersedes.id].to, related.id);
    assert!(!graph_at(&w, first.succ_opt().unwrap())
        .edges
        .contains_key(&blocker.id));

    let confirm = decision(&kb, &inferred, DecisionAction::Confirm);
    store_claim(&kb, &confirm).unwrap();
    let next = memory::Memory::load(&kb).unwrap();
    assert_eq!(
        graph_at(&next, first)
            .parents(&ui, inferred.project.as_ref())
            .cloned()
            .collect::<Vec<_>>(),
        [item_id("voucher")]
    );
    let undo = decision(&kb, &confirm, DecisionAction::Reverse);
    store_claim(&kb, &undo).unwrap();
    let restored = memory::Memory::load(&kb).unwrap();
    assert_eq!(graph_at(&restored, first), graph);
    store_claim(&kb, &decision(&kb, &undo, DecisionAction::Reverse)).unwrap();
    assert_eq!(
        graph_at(&memory::Memory::load(&kb).unwrap(), first),
        graph_at(&next, first)
    );
}

#[test]
fn merge_can_canonicalize_edges_without_inheriting_status_and_undo_restores_endpoints() {
    use pith_core::entities::{EntityKind, EntityOp, EntityRecord};
    use pith_core::records::{Correction, CorrectionOp, CorrectionSource, ItemOp, ItemStatus};
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "UI is done. Sort and voucher are open.", common::t0());
    let seed = new_batch_id();
    let create = |name: &str| EntityRecord {
        batch: seed.clone(),
        at: note.captured_at,
        status: Status::Confirmed,
        op: EntityOp::Create {
            id: item_id(name),
            kind: EntityKind::Item,
            name: name.into(),
        },
    };
    let item = |name: &str, done: bool| {
        let mut fact = fact(&seed, &note);
        fact.body = FactBody::Item {
            op: ItemOp::Create,
            item: item_id(name),
            to: None,
            to_status: done.then_some(ItemStatus::Done),
            due: None,
            project: None,
            text: None,
        };
        Record::Fact(fact)
    };
    store::append_batch(
        &kb,
        &seed,
        &[item("ui", true), item("voucher", false)],
        &[create("ui"), create("voucher"), create("sort")],
        &[filing(&seed, &note, Outcome::Filed)],
        note.captured_at,
    )
    .unwrap();
    let child = parent(&kb, "ui", "voucher");
    let inferred = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    store_claim(&kb, &child).unwrap();
    store_claim(&kb, &inferred).unwrap();
    filer::rebuild(&kb).unwrap();
    let page = fs::read_to_string(kb.state_dir().join("items/ui.md")).unwrap();
    assert!(page.contains("## Confirmed links\n\n- Part of: [voucher](voucher.md)"));
    assert!(page.contains("## Inferred links\n\n- Part of: [voucher](voucher.md)"));
    let kb_before = memory::Memory::load(&kb).unwrap();
    assert_eq!(
        kb_before.st.items[&item_id("voucher")].status,
        ItemStatus::Open
    );

    let batch = new_batch_id();
    let merge = Record::Correction(Correction {
        id: new_fact_id(),
        batch: batch.clone(),
        op: CorrectionOp::MergeEntity {
            from: item_id("ui"),
            into: item_id("sort"),
        },
        source: CorrectionSource::Owner,
        status: Status::Confirmed,
        resolves: None,
        at: note.captured_at + common::secs(1),
    });
    store::append_batch(
        &kb,
        &batch,
        &[merge],
        &[],
        &[],
        note.captured_at + common::secs(1),
    )
    .unwrap();
    let (canonical, _) = memory::consistent(&kb).unwrap();
    assert_eq!(canonical.st.graph.edges[&child.id].from, item_id("sort"));
    assert_eq!(
        canonical.st.items[&item_id("voucher")].status,
        ItemStatus::Open
    );
    pith_core::questions::undo_batch(&kb, &batch, note.captured_at + common::secs(2)).unwrap();
    let (restored, _) = memory::consistent(&kb).unwrap();
    assert_eq!(restored.st.graph, kb_before.st.graph);
}

#[test]
fn schema_two_edges_survive_partial_refresh_and_failed_checkpoint() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let first = parent(&kb, "ui", "voucher");
    store_claim(&kb, &first).unwrap();
    let (before, index) = memory::consistent(&kb).unwrap();
    drop(index);
    let path = kb.pith_dir().join("index.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE edges; PRAGMA user_version=1;")
        .unwrap();
    assert!(index::Index::checked(&kb, &before.k, &before.notes).is_err());
    drop(db);
    drop(memory::consistent(&kb).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    let rowid = || {
        db.query_row(
            "SELECT rowid FROM edges WHERE assertion_id=?1",
            [first.id.as_str()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    let stamp = || {
        db.query_row("SELECT source FROM checkpoint", [], |r| {
            r.get::<_, Vec<u8>>(0)
        })
        .unwrap()
    };
    let count = || {
        db.query_row("SELECT count(*) FROM edges", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let saved = (rowid(), stamp());
    let second = parent(&kb, "sort", "voucher");
    store_claim(&kb, &second).unwrap();
    let next = memory::Memory::load(&kb).unwrap();
    db.execute_batch(
        "CREATE TRIGGER stop_edge_refresh BEFORE UPDATE ON checkpoint
        BEGIN SELECT RAISE(ABORT, 'injected interruption'); END;",
    )
    .unwrap();
    assert!(index::refresh_locked(&kb, &next.k, &next.notes, &next.st).is_err());
    assert_eq!((rowid(), stamp()), saved);
    assert_eq!(count(), 1);
    db.execute_batch("DROP TRIGGER stop_edge_refresh").unwrap();
    assert_eq!(
        index::refresh_locked(&kb, &next.k, &next.notes, &next.st).unwrap(),
        Some(1)
    );
    assert_eq!(rowid(), saved.0);
    assert_eq!(count(), 2);
    let capture = common::add(&kb, "Unrelated note", common::t0() + common::secs(10));
    let batch = new_batch_id();
    store::append_batch(
        &kb,
        &batch,
        &[Record::Fact(fact(&batch, &capture))],
        &[],
        &[filing(&batch, &capture, Outcome::Filed)],
        capture.captured_at,
    )
    .unwrap();
    let advanced = memory::Memory::load(&kb).unwrap();
    assert_eq!(advanced.notes.last().unwrap().id, capture.id);
    assert_eq!(
        index::refresh_locked(&kb, &advanced.k, &advanced.notes, &advanced.st).unwrap(),
        Some(2)
    );
    assert_eq!(rowid(), saved.0);
    assert_eq!(count(), 2);
    let next_stamp = stamp();
    let cols = |db: &rusqlite::Connection| {
        let mut stmt = db.prepare("SELECT assertion_id,src,dst,kind,project,confirmed FROM edges ORDER BY assertion_id").unwrap();
        stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, bool>(5)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    let expected = cols(&db);
    drop(db);
    filer::rebuild(&kb).unwrap();
    let rebuilt = rusqlite::Connection::open(path).unwrap();
    assert_eq!(expected, cols(&rebuilt));
    assert_eq!(
        rebuilt
            .query_row("SELECT source FROM checkpoint", [], |r| r
                .get::<_, Vec<u8>>(0))
            .unwrap(),
        next_stamp
    );
}

#[test]
fn filing_keeps_same_title_items_distinct_and_uses_confirmed_scoped_aliases() {
    use pith_core::entities::{EntityKind, EntityOp, EntityRecord, Resolution};
    use pith_core::records::{Correction, CorrectionOp, CorrectionSource};
    let (dir, kb) = common::setup();
    format_two(&kb);
    let seed = new_batch_id();
    let at = common::t0();
    let topup = EntityId::new("project/topup");
    let calendar = EntityId::new("project/calendar");
    let create_project = |id: &EntityId, name: &str| EntityRecord {
        batch: seed.clone(),
        at,
        status: Status::Confirmed,
        op: EntityOp::Create {
            id: id.clone(),
            kind: EntityKind::Project,
            name: name.into(),
        },
    };
    store::append_batch(
        &kb,
        &seed,
        &[],
        &[
            create_project(&topup, "Topup"),
            create_project(&calendar, "Calendar"),
        ],
        &[],
        at,
    )
    .unwrap();

    for (step, project) in ["Topup", "Calendar"].into_iter().enumerate() {
        let note = common::add(
            &kb,
            &format!("{project} needs a Sorting task."),
            at + common::secs(1 + step as i64),
        );
        let reply = json!({"notes":[{"note":note.id,"facts":[{
            "type":"item","op":"create","item":"Sorting","project":project,"quote":note.text
        }]}]});
        assert_eq!(
            common::file(
                &kb,
                &dir.path().join(project),
                &[note],
                reply,
                at + common::secs(10)
            )
            .filed,
            1
        );
    }
    let w = memory::Memory::load(&kb).unwrap();
    let ids: BTreeMap<_, _> =
        w.st.items
            .iter()
            .map(|(id, item)| (item.project.clone().unwrap(), id.clone()))
            .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[&topup], ids[&calendar]);

    let confirmed_batch = new_batch_id();
    let corrections: Vec<_> = ids
        .values()
        .map(|id| {
            Record::Correction(Correction {
                id: new_fact_id(),
                batch: confirmed_batch.clone(),
                at: at + common::secs(11),
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                op: CorrectionOp::ConfirmEntity { entity: id.clone() },
            })
        })
        .collect();
    store::append_batch(
        &kb,
        &confirmed_batch,
        &corrections,
        &[],
        &[],
        at + common::secs(11),
    )
    .unwrap();
    for (project, subject) in &ids {
        let mut alias = owner_relationship(
            &kb,
            AssertionBody::Alias {
                subject: subject.clone(),
                value: "Ranker".into(),
            },
        );
        alias.project = Some(project.clone());
        store_claim(&kb, &alias).unwrap();
    }
    let subtype = owner_relationship(
        &kb,
        AssertionBody::Subtype {
            subject: ids[&topup].clone(),
            value: "task".into(),
        },
    );
    store_claim(&kb, &subtype).unwrap();
    let w = memory::Memory::load(&kb).unwrap();
    for project in [&topup, &calendar] {
        assert_eq!(
            w.reg
                .resolve_scoped(EntityKind::Item, "Ranker", Some(project), &w.st.items),
            Resolution::Known(ids[project].clone())
        );
    }
    assert!(matches!(
        w.reg
            .resolve_scoped(EntityKind::Person, "Ranker", Some(&topup), &w.st.items),
        Resolution::New(_)
    ));
    assert!(matches!(
        w.reg
            .resolve_scoped(EntityKind::Item, "Ranker", None, &w.st.items),
        Resolution::New(_)
    ));
    assert_eq!(w.reg.subtype(Some(&topup), &ids[&topup]), Some("task"));

    let note = common::add(&kb, "Calendar Ranker is blocked.", at + common::secs(90));
    let reply = json!({"notes":[{"note":note.id,"facts":[{
        "type":"item","op":"status","item":"Ranker","project":"Calendar",
        "to_status":"blocked","quote":note.text
    }]}]});
    assert_eq!(
        common::file(
            &kb,
            &dir.path().join("followup"),
            &[note],
            reply,
            at + common::secs(91)
        )
        .filed,
        1
    );
    let w = memory::Memory::load(&kb).unwrap();
    assert_eq!(w.st.items.len(), 2);
    assert_eq!(
        w.st.items[&ids[&calendar]].status,
        pith_core::records::ItemStatus::Blocked
    );
    assert_eq!(
        w.st.items[&ids[&topup]].status,
        pith_core::records::ItemStatus::Open
    );
}

#[test]
fn same_scope_create_uses_a_distinct_id_and_updates_in_the_same_note_follow_it() {
    use pith_core::entities::{EntityKind, EntityOp, EntityRecord};
    use pith_core::records::{ItemOp, ItemStatus};
    let (dir, kb) = common::setup();
    format_two(&kb);
    let at = common::t0();
    let original = item_id("sorting");
    let calendar = EntityId::new("project/calendar");
    let seed = new_batch_id();
    let prior = common::add(&kb, "Calendar has a Sorting task.", at);
    let mut created = fact(&seed, &prior);
    created.body = FactBody::Item {
        op: ItemOp::Create,
        item: original.clone(),
        to: None,
        to_status: None,
        due: None,
        project: Some(calendar.clone()),
        text: None,
    };
    let entity = |id: EntityId, kind, name: &str| EntityRecord {
        batch: seed.clone(),
        at,
        status: Status::Confirmed,
        op: EntityOp::Create {
            id,
            kind,
            name: name.into(),
        },
    };
    store::append_batch(
        &kb,
        &seed,
        &[Record::Fact(created)],
        &[
            entity(original.clone(), EntityKind::Item, "Sorting"),
            entity(calendar.clone(), EntityKind::Project, "Calendar"),
        ],
        &[filing(&seed, &prior, Outcome::Filed)],
        at,
    )
    .unwrap();

    let note = common::add(
        &kb,
        "Create another Calendar Sorting task. The new Sorting task is blocked.",
        at + common::secs(1),
    );
    let reply = json!({"notes":[{"note":note.id,"facts":[
        {"type":"item","op":"status","item":"Sorting","to_status":"blocked","quote":"The new Sorting task is blocked."},
        {"type":"item","op":"create","item":"Sorting","project":"Calendar","quote":"Create another Calendar Sorting task."}
    ]}]});
    assert_eq!(
        common::file(
            &kb,
            &dir.path().join("files"),
            &[note.clone()],
            reply,
            at + common::secs(2)
        )
        .filed,
        1
    );
    let w = memory::Memory::load(&kb).unwrap();
    let new_items: Vec<_> =
        w.st.facts
            .values()
            .filter(|fact| fact.note == note.id)
            .map(|fact| match &fact.body {
                FactBody::Item { item, .. } => item,
                _ => panic!("expected item fact"),
            })
            .collect();
    assert_eq!(new_items.len(), 2);
    assert_eq!(new_items[0], new_items[1]);
    assert_ne!(new_items[0], &original);
    assert_eq!(w.st.items[new_items[0]].project.as_ref(), Some(&calendar));
    assert_eq!(w.st.items[new_items[0]].status, ItemStatus::Blocked);
    assert_eq!(w.st.items[&original].status, ItemStatus::Open);

    let keyed = common::add(
        &kb,
        "Create CAL-12 and update item/sorting in Calendar.",
        at + common::secs(3),
    );
    let reply = json!({"notes":[{"note":keyed.id,"facts":[
        {"type":"item","op":"create","item":"CAL-12","project":"Calendar","quote":"Create CAL-12"},
        {"type":"item","op":"create","item":"item/sorting","project":"Calendar","quote":"update item/sorting in Calendar."}
    ]}]});
    assert_eq!(
        common::file(
            &kb,
            &dir.path().join("ids"),
            &[keyed.clone()],
            reply,
            at + common::secs(4)
        )
        .filed,
        1
    );
    let w = memory::Memory::load(&kb).unwrap();
    assert_eq!(w.st.items.len(), 3);
    assert!(w.st.items.contains_key(&item_id("cal-12")));
    assert!(w.st.facts.values().any(|f| f.note == keyed.id
        && matches!(&f.body, FactBody::Item { item, .. } if item == &original)));
}

#[test]
fn textual_blockers_require_verbatim_non_owner_support() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let note = common::add(&kb, "UI is blocked waiting for the vendor.", common::t0());
    let mut unsupported = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    unsupported.body = AssertionBody::BlockedBy {
        from: item_id("ui"),
        to: None,
        reason: Some("VPN access".into()),
    };
    assert!(store_claim(&kb, &unsupported).is_err());
    let mut supported = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    supported.body = AssertionBody::BlockedBy {
        from: item_id("ui"),
        to: None,
        reason: Some("waiting for the vendor".into()),
    };
    store_claim(&kb, &supported).unwrap();
    let owner = owner_relationship(&kb, unsupported.body);
    store_claim(&kb, &owner).unwrap();
    let w = memory::Memory::load(&kb).unwrap();
    assert_eq!(
        w.st.graph.edges[&owner.id].reason.as_deref(),
        Some("VPN access")
    );
    assert_eq!(
        w.st.graph.edges[&supported.id].reason.as_deref(),
        Some("waiting for the vendor")
    );
}

#[test]
fn provisional_sync_cycle_keeps_confirmed_parent_and_cannot_be_confirmed() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let established = parent(&kb, "ui", "voucher");
    store_claim(&kb, &established).unwrap();

    let note = common::add(&kb, "Voucher could be part of UI", common::t0());
    let mut provisional = claim(&kb, &new_batch_id(), vec![source(&note, None)]);
    provisional.body = AssertionBody::PartOf {
        from: item_id("voucher"),
        to: item_id("ui"),
    };
    simulate_synced_line(&kb, &provisional);
    simulate_synced_end_marker(&kb, &provisional.batch);

    let w = memory::Memory::load(&kb).unwrap();
    assert!(w.st.graph.edges.contains_key(&established.id));
    assert!(!w.st.graph.edges.contains_key(&provisional.id));
    assert_eq!(w.st.graph.conflicts.len(), 1);
    let confirm = decision(&kb, &provisional, DecisionAction::Confirm);
    let err = store_claim(&kb, &confirm).unwrap_err();
    assert!(format!("{err:#}").contains("parent cycle"));
    assert!(store::load(&kb)
        .unwrap()
        .assertions
        .iter()
        .all(|a| a.id != confirm.id));
}

#[test]
fn ordinary_project_link_preflight_rejects_a_new_parent_cycle() {
    use pith_core::records::ItemOp;
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let mut implicit = parent(&kb, "ui", "voucher");
    implicit.project = None;
    store_claim(&kb, &implicit).unwrap();
    let explicitly_scoped = parent(&kb, "voucher", "ui");
    store_claim(&kb, &explicitly_scoped).unwrap();
    assert_eq!(memory::Memory::load(&kb).unwrap().st.graph.edges.len(), 2);

    let batch = new_batch_id();
    let note = common::add(&kb, "Move UI into Topup", common::t0());
    let mut moved = fact(&batch, &note);
    moved.body = FactBody::Item {
        op: ItemOp::LinkProject,
        item: item_id("ui"),
        to: None,
        to_status: None,
        due: None,
        project: explicitly_scoped.project.clone(),
        text: None,
    };
    let error = store::append_batch(
        &kb,
        &batch,
        &[Record::Fact(moved)],
        &[],
        &[filing(&batch, &note, Outcome::Filed)],
        note.captured_at,
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("parent cycle"));
    assert!(!store::load(&kb).unwrap().batch_ends.contains_key(&batch));
}
