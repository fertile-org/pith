mod common;
use common::{add, secs, setup, t0};
use pith_core::{
    ask::{self, Mode, QueryPlan},
    config::Config,
    entities::{entity_id, EntityKind, EntityOp, EntityRecord, Registry},
    extract, ids::{BatchId, FactId, NoteId}, inbox::Note,
    index::{self, Index}, records::*, state, store::Knowledge,
};
use serde_json::json;
use std::{collections::BTreeSet, time::Instant};

#[test]
fn score_distinct_five() {
    let got = ["a", "a", "x", "b", "c", "d", "e"];
    assert_eq!(score(&got, &["a", "d", "e"], &["x"]), (2, 3, 1));
    assert_eq!(score(&[], &["a"], &[]), (0, 1, 0));
}
fn score(got: &[&str], want: &[&str], exclude: &[&str]) -> (usize, usize, usize) {
    let mut seen = BTreeSet::new();
    let top: BTreeSet<_> = got.iter().copied().filter(|id| seen.insert(*id)).take(5).collect();
    let count = |xs: &[&str]| xs.iter().filter(|x| top.contains(**x)).count();
    (count(want), want.len(), count(exclude))
}

#[test]
fn stable_history() {
    let (notes, k) = history(30);
    assert_eq!((notes.len(), k.filed.len(), k.records.len()), (30, 30, 30));
    assert_eq!(history(30), (notes.clone(), k.clone()));
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    assert_eq!(st.items.len(), 30);
    assert!(st.items.values().all(|x| x.status == ItemStatus::Done));
    assert!(notes.iter().skip(10).all(|n| !n.text.contains("voucher")));
}

fn history(size: usize) -> (Vec<Note>, Knowledge) {
    assert!(size >= 30);
    let mut notes = Vec::with_capacity(size);
    let mut k = Knowledge::default();
    let mut projects = BTreeSet::new();
    for i in 0..size {
        let (project, title) = match i {
            0 => ("Topup", "Topup voucher UI".to_owned()),
            1 => ("Topup", "Topup voucher sorting".to_owned()),
            2 => ("Gift", "Gift voucher UI".to_owned()),
            3 => ("Topup", "Topup login".to_owned()),
            4 => ("Travel", "Duyệt chi phí công tác".to_owned()),
            5 => ("Travel", "Đặt vé máy bay".to_owned()),
            _ if i % 2 == 0 => ("Ops", format!("Kiểm tra báo cáo {i}")),
            _ => ("Ops", format!("Review inventory {i}")),
        };
        let at = t0() + secs(i as i64 * 60);
        let note = NoteId::new(format!("n_{}_{i:08}", at.format("%Y%m%d%H%M%S")));
        let batch = BatchId::new(format!("b_{i:08}"));
        let pid = entity_id(EntityKind::Project, project);
        let item = entity_id(EntityKind::Item, &title);
        let create = |kind, id, name| EntityRecord {
            batch: batch.clone(), op: EntityOp::Create { id, kind, name },
            status: Status::Confirmed, at,
        };
        if projects.insert(project) {
            k.entities.push(create(EntityKind::Project, pid.clone(), project.into()));
        }
        k.entities.push(create(EntityKind::Item, item.clone(), title.clone()));
        notes.push(Note { id: note.clone(), device: "d_eval".into(), captured_at: at, text: title.clone() });
        k.records.push(Record::Fact(Fact {
            id: FactId::new(format!("f_{i:08}")), note: note.clone(), batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Create, item, project: Some(pid), to_status: Some(ItemStatus::Done),
                to: None, due: None, text: None,
            },
            when: Some(When::Day(at.date_naive())), when_text: None, quote: title,
            speaker: None, status: Status::Confirmed, doubts: vec![], by: "fixture".into(), at,
        }));
        k.filed.push(FiledLine { note, batch: batch.clone(), outcome: Outcome::Filed, at });
        k.batch_ends.insert(batch, at);
    }
    (notes, k)
}
