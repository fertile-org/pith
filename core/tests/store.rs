use chrono::{DateTime, FixedOffset};
use pith_core::entities::{EntityKind, EntityOp, EntityRecord};
use pith_core::ids::*;
use pith_core::kb::Kb;
use pith_core::records::*;
use pith_core::store::{append_batch, append_batch_without_end_marker, load};
use std::fs;
use std::path::Path;

fn t(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).unwrap()
}

fn kb_for(root: &Path, device: &str) -> Kb {
    fs::create_dir_all(root.join("facts").join(device)).unwrap();
    Kb { root: root.to_path_buf(), device: device.to_string() }
}

fn fact(batch: &BatchId, note: &NoteId, at: &str) -> Fact {
    Fact {
        id: new_fact_id(),
        note: note.clone(),
        batch: batch.clone(),
        body: FactBody::Item {
            op: ItemOp::Assign,
            item: EntityId::new("item/ABC-1"),
            to: Some(EntityId::new("person/loc")),
            to_status: None,
            due: None,
            project: None,
            text: None,
        },
        when: None,
        when_text: None,
        quote: "Lộc takes ABC-1".into(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "model".into(),
        at: t(at),
    }
}

fn filed(note: &NoteId, batch: &BatchId, at: &str) -> FiledLine {
    FiledLine { note: note.clone(), batch: batch.clone(), outcome: Outcome::Filed, at: t(at) }
}

fn write(kb: &Kb, note: &NoteId, at: &str) -> Fact {
    let b = new_batch_id();
    let f = fact(&b, note, at);
    append_batch(kb, &b, &[Record::Fact(f.clone())], &[], &[filed(note, &b, at)], t(at)).unwrap();
    f
}

#[test]
fn fact_json_shape() {
    let b = new_batch_id();
    let n = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let mut f = fact(&b, &n, "2026-12-12T10:15:00+07:00");
    f.when = Some(When::Range {
        from: "2026-12-12".parse().unwrap(),
        to: "2026-12-14".parse().unwrap(),
    });
    let rec = Record::Fact(f);
    let v = serde_json::to_value(&rec).unwrap();
    assert_eq!(v["kind"], "fact");
    assert_eq!(v["type"], "item");
    assert_eq!(v["op"], "assign");
    assert_eq!(v["status"], "confirmed");
    assert_eq!(v["when"]["from"], "2026-12-12");
    assert!(v.get("to_status").is_none());
    let back: Record = serde_json::from_str(&serde_json::to_string(&rec).unwrap()).unwrap();
    assert_eq!(back, rec);
}

#[test]
fn all_bodies_and_corrections_round_trip() {
    let b = new_batch_id();
    let n = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let bodies = vec![
        FactBody::Decision { op: DecisionOp::Make, project: None, text: "x".into(), target: None },
        FactBody::Shipped { to_status: None, what: "w".into(), project: None, impact: Some("i".into()) },
        FactBody::Metric { name: "m".into(), value: 1.5, unit: Some("ms".into()) },
        FactBody::Meeting { meeting_kind: Some("sync".into()), attendees: vec![EntityId::new("person/a")] },
        FactBody::Idea { op: IdeaOp::Status, text: "i".into(), to_status: Some(IdeaStatus::Parked) },
        FactBody::Note { tags: vec!["a".into()] },
    ];
    for body in bodies {
        let mut f = fact(&b, &n, "2026-12-12T10:15:00+07:00");
        f.body = body;
        f.when = Some(When::Day("2026-12-12".parse().unwrap()));
        let r = Record::Fact(f);
        let back: Record = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back, r);
    }
    let c = Record::Correction(Correction {
        id: new_fact_id(),
        batch: b.clone(),
        op: CorrectionOp::Replace {
            fact: new_fact_id(),
            with: FactBody::Note { tags: vec![] },
            when: None,
        },
        source: CorrectionSource::Model { note: n, quote: "q".into() },
        status: Status::Unconfirmed,
        resolves: None,
        at: t("2026-12-12T10:15:00+07:00"),
    });
    let back: Record = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
    assert_eq!(back, c);
}

#[test]
fn owner_lines_deserialize() {
    let line = r#"{"batch":"b_x","op":"create","id":"person/me","kind":"person","name":"Hùng","status":"confirmed","at":"2026-12-12T10:00:00+07:00"}"#;
    let e: EntityRecord = serde_json::from_str(line).unwrap();
    assert!(matches!(e.op, EntityOp::Create { kind: EntityKind::Person, .. }));
    let line = r#"{"batch":"b_x","op":"alias","id":"person/me","alias":"H","status":"confirmed","at":"2026-12-12T10:00:00+07:00"}"#;
    assert!(matches!(serde_json::from_str::<EntityRecord>(line).unwrap().op, EntityOp::Alias { .. }));
}

#[test]
fn late_device_winner_matches_full_replay() {
    use pith_core::{entities::Registry, memory::Memory, state};
    let tmp = tempfile::tempdir().unwrap();
    let a = kb_for(tmp.path(), "d_a");
    let b = kb_for(tmp.path(), "d_b");
    let n = NoteId::new("n_conflict");
    let loser = write(&a, &n, "2026-12-12T12:00:00+07:00");
    let prior = Memory::from_parts(vec![], load(&a).unwrap());
    assert!(prior.st.facts.contains_key(&loser.id));

    let partial = BatchId::new("b_partial");
    let at = "2026-12-12T09:00:00+07:00";
    append_batch_without_end_marker(
        &b, &partial, &[Record::Fact(fact(&partial, &n, at))], &[], &[filed(&n, &partial, at)], t(at),
    )
    .unwrap();
    assert_eq!(load(&a).unwrap(), prior.k);

    let winner = write(&b, &n, "2026-12-12T10:00:00+07:00");
    let k = load(&a).unwrap();
    let reg = Registry::from_knowledge(&k);
    let (next, _) = state::advance(&prior, &k, &[], &reg);
    assert_eq!(next, state::compute(&k, &[], &reg));
    assert!(!next.facts.contains_key(&loser.id));
    assert!(next.facts.contains_key(&winner.id));
}

#[test]
fn incomplete_batch_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let kb = kb_for(dir.path(), "d_a");
    let note = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let a = new_batch_id();
    let fa = fact(&a, &note, "2026-12-12T10:00:00+07:00");
    append_batch_without_end_marker(
        &kb, &a, &[Record::Fact(fa)], &[], &[filed(&note, &a, "2026-12-12T10:00:00+07:00")],
        t("2026-12-12T10:00:00+07:00"),
    )
    .unwrap();
    let other = NoteId::new("n_20261212101600_bbbbbbbbbbbbb");
    let fb = write(&kb, &other, "2026-12-12T10:01:00+07:00");
    let k = load(&kb).unwrap();
    assert_eq!(k.records, vec![Record::Fact(fb)]);
    assert_eq!(k.filed.len(), 1);

    // Re-filing the crashed note in batch C yields exactly one copy.
    let fc = write(&kb, &note, "2026-12-12T10:02:00+07:00");
    let k = load(&kb).unwrap();
    let for_note: Vec<_> = k
        .records
        .iter()
        .filter(|r| matches!(r, Record::Fact(f) if f.note == note))
        .collect();
    assert_eq!(for_note, vec![&Record::Fact(fc)]);
}

#[test]
fn duplicate_filing_keeps_earliest() {
    let dir = tempfile::tempdir().unwrap();
    let a = kb_for(dir.path(), "d_a");
    let b = kb_for(dir.path(), "d_b");
    let note = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let late = write(&a, &note, "2026-12-12T10:05:00+07:00");
    let early = write(&b, &note, "2026-12-12T10:00:00+07:00");
    for _ in 0..2 {
        let k = load(&a).unwrap();
        assert_eq!(k.records, vec![Record::Fact(early.clone())]);
        assert_eq!(k.filed.len(), 1);
        assert_ne!(early.batch, late.batch);
    }
}

#[test]
fn duplicate_drops_only_that_note_and_keeps_corrections() {
    let dir = tempfile::tempdir().unwrap();
    let a = kb_for(dir.path(), "d_a");
    let b = kb_for(dir.path(), "d_b");
    let n1 = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let n2 = NoteId::new("n_20261212101600_bbbbbbbbbbbbb");
    write(&b, &n1, "2026-12-12T10:00:00+07:00");
    let batch = new_batch_id();
    let at = "2026-12-12T10:05:00+07:00";
    let f2 = fact(&batch, &n2, at);
    let corr = Correction {
        id: new_fact_id(),
        batch: batch.clone(),
        op: CorrectionOp::ConfirmEntity { entity: EntityId::new("person/x") },
        source: CorrectionSource::Owner,
        status: Status::Confirmed,
        resolves: None,
        at: t(at),
    };
    append_batch(
        &a, &batch,
        &[Record::Fact(fact(&batch, &n1, at)), Record::Fact(f2.clone()), Record::Correction(corr.clone())],
        &[], &[filed(&n1, &batch, at), filed(&n2, &batch, at)], t(at),
    )
    .unwrap();
    let k = load(&a).unwrap();
    assert!(k.records.contains(&Record::Fact(f2)));
    assert!(k.records.contains(&Record::Correction(corr)));
    assert_eq!(k.records.len(), 3);
}

#[test]
fn merges_devices() {
    let dir = tempfile::tempdir().unwrap();
    let a = kb_for(dir.path(), "d_a");
    let b = kb_for(dir.path(), "d_b");
    let fa = write(&a, &NoteId::new("n_20261212101500_aaaaaaaaaaaaa"), "2026-12-12T10:00:00+07:00");
    let fb = write(&b, &NoteId::new("n_20261212101600_bbbbbbbbbbbbb"), "2027-01-01T10:00:00+07:00");
    let k = load(&a).unwrap();
    assert_eq!(k.records.len(), 2);
    assert!(k.records.contains(&Record::Fact(fa)));
    assert!(k.records.contains(&Record::Fact(fb)));
    assert!(dir.path().join("facts/d_b/2027-01.jsonl").exists());
}

#[test]
fn torn_trailing_line_and_bad_middle_line_are_skipped_with_warnings() {
    let dir = tempfile::tempdir().unwrap();
    let kb = kb_for(dir.path(), "d_a");
    let f = write(&kb, &NoteId::new("n_20261212101500_aaaaaaaaaaaaa"), "2026-12-12T10:00:00+07:00");
    let month = dir.path().join("facts/d_a/2026-12.jsonl");
    let good = fs::read_to_string(&month).unwrap();
    fs::write(&month, format!("{good}{{\"kind\":\"fact\",\"id\":")).unwrap();
    assert_eq!(load(&kb).unwrap().records, vec![Record::Fact(f.clone())]);
    fs::write(&month, format!("{good}not json\n")).unwrap();
    let k = load(&kb).unwrap();
    assert_eq!(k.records, vec![Record::Fact(f)]);
    assert_eq!(k.warnings.len(), 1, "{:?}", k.warnings);
    assert!(k.warnings[0].contains("2026-12.jsonl:2"), "{:?}", k.warnings);
}

#[test]
fn line_cut_mid_utf8_between_complete_batches_loads_both() {
    let dir = tempfile::tempdir().unwrap();
    let kb = kb_for(dir.path(), "d_a");
    let n1 = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let n2 = NoteId::new("n_20261212101600_bbbbbbbbbbbbb");
    let f1 = write(&kb, &n1, "2026-12-12T10:00:00+07:00");
    let month = dir.path().join("facts/d_a/2026-12.jsonl");
    let mut bytes = fs::read(&month).unwrap();
    // `"Lộ` cut inside the 3-byte `ộ`.
    bytes.extend_from_slice(b"{\"kind\":\"fact\",\"quote\":\"L\xE1\xBB");
    fs::write(&month, bytes).unwrap();
    let f2 = write(&kb, &n2, "2026-12-12T10:05:00+07:00");
    let k = load(&kb).unwrap();
    assert_eq!(k.records, vec![Record::Fact(f1), Record::Fact(f2)]);
    assert_eq!(k.warnings.len(), 1, "{:?}", k.warnings);
}

#[test]
fn nul_filled_tail_then_append_loads_with_one_warning() {
    let dir = tempfile::tempdir().unwrap();
    let kb = kb_for(dir.path(), "d_a");
    let n1 = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let n2 = NoteId::new("n_20261212101600_bbbbbbbbbbbbb");
    let f1 = write(&kb, &n1, "2026-12-12T10:00:00+07:00");
    let month = dir.path().join("facts/d_a/2026-12.jsonl");
    let mut bytes = fs::read(&month).unwrap();
    bytes.extend_from_slice(&[0u8; 64]);
    fs::write(&month, bytes).unwrap();
    let f2 = write(&kb, &n2, "2026-12-12T10:05:00+07:00");
    let k = load(&kb).unwrap();
    assert_eq!(k.records, vec![Record::Fact(f1), Record::Fact(f2)]);
    assert_eq!(k.warnings.len(), 1, "{:?}", k.warnings);
}

#[test]
fn init_owner_loads_through_store() {
    let dir = tempfile::tempdir().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Hùng", &["H".to_string()]).unwrap();
    let k = load(&kb).unwrap();
    assert_eq!(k.entities.len(), 3);
    assert!(k.records.is_empty() && k.filed.is_empty());
}

fn failed(note: &NoteId, batch: &BatchId, at: &str) -> FiledLine {
    FiledLine {
        note: note.clone(),
        batch: batch.clone(),
        outcome: Outcome::Failed { reason: "timeout".into(), attempts: 3 },
        at: t(at),
    }
}

#[test]
fn failed_line_never_wins() {
    let dir = tempfile::tempdir().unwrap();
    let kb = kb_for(dir.path(), "d_a");
    let note = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let a = new_batch_id();
    append_batch(&kb, &a, &[], &[], &[failed(&note, &a, "2026-12-12T10:00:00+07:00")], t("2026-12-12T10:00:00+07:00")).unwrap();
    let fb = write(&kb, &note, "2026-12-12T10:05:00+07:00");
    let k = load(&kb).unwrap();
    assert_eq!(k.records, vec![Record::Fact(fb.clone())]);
    assert_eq!(k.filed.len(), 2, "failed history is kept");
    assert!(k.filed.iter().any(|l| l.batch == fb.batch && l.outcome == Outcome::Filed));
}

#[test]
fn no_facts_can_win_over_later_filed() {
    let dir = tempfile::tempdir().unwrap();
    let kb = kb_for(dir.path(), "d_a");
    let note = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let a = new_batch_id();
    let nf = FiledLine { note: note.clone(), batch: a.clone(), outcome: Outcome::NoFacts, at: t("2026-12-12T10:00:00+07:00") };
    append_batch(&kb, &a, &[], &[], &[nf], t("2026-12-12T10:00:00+07:00")).unwrap();
    write(&kb, &note, "2026-12-12T10:05:00+07:00");
    let k = load(&kb).unwrap();
    assert!(k.records.is_empty());
    assert_eq!(k.filed.len(), 1);
    assert_eq!(k.filed[0].outcome, Outcome::NoFacts);
}

#[test]
fn append_after_torn_tail_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let kb = kb_for(dir.path(), "d_a");
    let n1 = NoteId::new("n_20261212101500_aaaaaaaaaaaaa");
    let n2 = NoteId::new("n_20261212101600_bbbbbbbbbbbbb");
    let f1 = write(&kb, &n1, "2026-12-12T10:00:00+07:00");
    let month = dir.path().join("facts/d_a/2026-12.jsonl");
    let mut s = fs::read_to_string(&month).unwrap();
    s.push_str("{\"kind\":\"fact\",\"id\":");
    fs::write(&month, s).unwrap();
    let f2 = write(&kb, &n2, "2026-12-12T10:05:00+07:00");
    let k = load(&kb).unwrap();
    assert_eq!(k.records, vec![Record::Fact(f1), Record::Fact(f2)]);
}
