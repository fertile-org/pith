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

#[test]
fn bilingual_probe() {
    let (dir, kb) = setup();
    let (notes, k) = history(30);
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    index::rebuild(&kb, &k, &notes, &st).unwrap();
    let idx = Index::open(&kb).unwrap();
    let mut total = (0, 0);
    for (name, query, want, avoid) in cases() {
        let mut input = notes.last().unwrap().clone();
        input.id = NoteId::new("n_probe");
        input.captured_at += secs(86400);
        input.text = query.into();
        let ctx = extract::gather(&k, &notes, &[input], &reg, &st, &Config::default());
        let payload = extract::request(&ctx).user;
        let visible = want.iter().filter(|&&i| payload.contains(&notes[i].text)).count();
        let hits = lookup(&idx, &st, &reg, query);
        let ids = |rows: &[usize]| rows.iter().map(|&i| notes[i].id.as_str()).collect::<Vec<_>>();
        let ranked = hits.iter().map(String::as_str).collect::<Vec<_>>();
        let (found, targets, distractors) = score(&ranked, &ids(&want), &ids(&avoid));
        if name == "literal" {
            let item = entity_id(EntityKind::Item, &notes[want[0]].text);
            assert!(ctx.entities.iter().any(|entity| entity.id == item));
            assert_eq!((found, targets, visible), (1, 1, 1));
        }
        total.0 += found;
        total.1 += targets;
        println!("{}", json!({"case":name,"filing_visible":visible,"filing_bytes":payload.len(),
            "ask_found":found,"targets":targets,"distractors":distractors,"ranking":hits}));
    }
    assert_eq!(total.1, 8);
    println!("{}", json!({"ask_hits":total.0,"ask_targets":total.1}));
    drop(idx);
    drop(dir);
}

fn cases() -> Vec<(&'static str, &'static str, Vec<usize>, Vec<usize>)> {
    vec![
        ("literal", "Topup voucher UI", vec![0], vec![2]),
        ("topic", "Topup voucher", vec![0, 1], vec![2, 3]),
        ("filing", "Topup voucher feature stopped by compliance", vec![0, 1], vec![2]),
        ("mixed", "Voucher Topup bị chặn", vec![0, 1], vec![2]),
        ("cross_language", "business trip expense approval", vec![4], vec![5]),
    ]
}

fn lookup(idx: &Index, st: &state::State, reg: &Registry, query: &str) -> Vec<String> {
    let plan = QueryPlan {
        entities: vec![], types: vec![], from: None, to: None,
        mode: Mode::Search, terms: vec![query.to_owned()],
    };
    let bundle = ask::try_retrieve(idx, st, reg, &plan, &[], 6000).unwrap();
    bundle.items.into_iter().map(|row| {
        if row.kind == "fact" {
            st.facts[&FactId::new(row.id)].note.to_string()
        } else {
            assert_eq!(row.kind, "note");
            row.id
        }
    }).collect()
}
