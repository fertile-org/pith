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
            to: Some(EntityId::new("person/nhật-quân")),
            to_status: None,
            due: None,
            project: None,
            text: None,
        },
        when: None,
        when_text: None,
        quote: "Quân takes ABC-1506".into(),
        speaker: None,
        status: Status::Unconfirmed,
        doubts: vec![Doubt::AmbiguousEntity],
        by: "t".into(),
        at,
    };
    let ents = [
        ent("person/nhật-quân", EntityKind::Person, "Nhật Quân"),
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
    assert!(text.contains("Is \"Quân\" the same as Nhật Quân?"), "{text}");
    assert!(text.contains("1) Yes"), "{text}");

    let reg = Registry::from_knowledge(&store::load(&kb).unwrap());
    assert_eq!(reg.resolve(EntityKind::Person, "Quân"), Resolution::Known(EntityId::new("person/nhật-quân")));
}
