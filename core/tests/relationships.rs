mod common;

use pith_core::{
    assertions::{Assertion, AssertionBody, AssertionOrigin, AssertionSource, DecisionAction, VERSION},
    filer, git,
    ids::{new_assertion_id, new_batch_id, new_fact_id, BatchId, EntityId},
    inbox::{self, Note},
    index, kb::Kb, memory,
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
    assert!(error.to_string().contains(marker.to_string_lossy().as_ref()));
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
