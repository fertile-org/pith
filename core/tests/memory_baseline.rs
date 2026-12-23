mod common;
use common::{add, secs, setup, t0};
use pith_core::{
    ask::{self, Mode, QueryPlan},
    config::Config,
    entities::{entity_id, EntityKind, EntityOp, EntityRecord, Registry},
    extract,
    ids::{BatchId, FactId, NoteId},
    inbox::Note,
    index::{self, Index},
    records::*,
    state,
    store::Knowledge,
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
    let top: BTreeSet<_> = got
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .take(5)
        .collect();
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
    history_with_sorting(size, "Topup voucher sorting")
}

fn history_with_sorting(size: usize, sorting: &str) -> (Vec<Note>, Knowledge) {
    assert!(size >= 30);
    let mut notes = Vec::with_capacity(size);
    let mut k = Knowledge::default();
    let mut projects = BTreeSet::new();
    for i in 0..size {
        let (project, title) = match i {
            0 => ("Topup", "Topup voucher UI".to_owned()),
            1 => ("Topup", sorting.to_owned()),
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
            batch: batch.clone(),
            op: EntityOp::Create { id, kind, name },
            status: Status::Confirmed,
            at,
        };
        if projects.insert(project) {
            k.entities
                .push(create(EntityKind::Project, pid.clone(), project.into()));
        }
        k.entities
            .push(create(EntityKind::Item, item.clone(), title.clone()));
        notes.push(Note {
            id: note.clone(),
            device: "d_eval".into(),
            captured_at: at,
            text: title.clone(),
        });
        k.records.push(Record::Fact(Fact {
            id: FactId::new(format!("f_{i:08}")),
            note: note.clone(),
            batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Create,
                item,
                project: Some(pid),
                to_status: Some(ItemStatus::Done),
                to: None,
                due: None,
                text: None,
            },
            when: Some(When::Day(at.date_naive())),
            when_text: None,
            quote: title,
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "fixture".into(),
            at,
        }));
        k.filed.push(FiledLine {
            note,
            batch: batch.clone(),
            outcome: Outcome::Filed,
            at,
        });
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
        let visible = want
            .iter()
            .filter(|&&i| payload.contains(&notes[i].text))
            .count();
        let hits = lookup(&idx, &st, &reg, query);
        let ids = |rows: &[usize]| {
            rows.iter()
                .map(|&i| notes[i].id.as_str())
                .collect::<Vec<_>>()
        };
        let ranked = hits.iter().map(String::as_str).collect::<Vec<_>>();
        let (found, targets, distractors) = score(&ranked, &ids(&want), &ids(&avoid));
        if name == "literal" {
            let item = entity_id(EntityKind::Item, &notes[want[0]].text);
            assert!(ctx.entities.iter().any(|entity| entity.id == item));
            assert_eq!((found, targets, visible), (1, 1, 1));
        }
        total.0 += found;
        total.1 += targets;
        println!(
            "{}",
            json!({"case":name,"filing_visible":visible,"filing_bytes":payload.len(),
            "ask_found":found,"targets":targets,"distractors":distractors,"ranking":hits})
        );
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
        (
            "filing",
            "Topup voucher feature stopped by compliance",
            vec![0, 1],
            vec![2],
        ),
        ("mixed", "Voucher Topup bị chặn", vec![0, 1], vec![2]),
        (
            "cross_language",
            "business trip expense approval",
            vec![4],
            vec![5],
        ),
    ]
}

fn lookup(idx: &Index, st: &state::State, reg: &Registry, query: &str) -> Vec<String> {
    let plan = QueryPlan {
        entities: vec![],
        types: vec![],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        mode: Mode::Search,
        terms: vec![query.to_owned()],
    };
    let bundle = ask::try_retrieve(idx, st, reg, &plan, &[], 6000).unwrap();
    bundle
        .items
        .into_iter()
        .map(|row| {
            if row.kind == "fact" {
                st.facts[&FactId::new(row.id)].note.to_string()
            } else {
                assert_eq!(row.kind, "note");
                row.id
            }
        })
        .collect()
}

#[test]
fn nearest_rank_p95() {
    assert_eq!(p95((1..=100).rev().collect()), 95);
    assert_eq!(p95(vec![3]), 3);
}

#[test]
#[ignore = "local performance baseline"]
fn scale_memory() {
    for size in [1_000, 10_000, 100_000] {
        measure(size);
    }
}

fn p95(mut samples: Vec<u128>) -> u128 {
    samples.sort_unstable();
    samples[(samples.len() * 95).div_ceil(100) - 1]
}

fn measure(size: usize) {
    let (_dir, kb) = setup();
    let (notes, k) = history(size);
    let start = Instant::now();
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let replay_ms = start.elapsed().as_millis();
    let start = Instant::now();
    index::rebuild(&kb, &k, &notes, &st).unwrap();
    let rebuild_ms = start.elapsed().as_millis();
    let bytes = std::fs::metadata(kb.pith_dir().join("index.sqlite"))
        .unwrap()
        .len();
    let planner_bytes = ask::plan_request("Topup voucher", &reg, t0().date_naive())
        .user
        .len();
    let idx = Index::open(&kb).unwrap();
    let start = Instant::now();
    assert!(!lookup(&idx, &st, &reg, "Topup voucher").is_empty());
    let first_us = start.elapsed().as_micros();
    let mut times = Vec::new();
    for term in [
        "Topup voucher",
        "inventory",
        "báo cáo",
        "chi phí",
        "missingterm",
    ] {
        let samples = (0..100)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(lookup(&idx, &st, &reg, term));
                start.elapsed().as_micros()
            })
            .collect();
        times.push(json!({"term":term,"p95_us":p95(samples)}));
    }
    let capture = (0..100)
        .map(|i| {
            let at = t0() + secs(i);
            let start = Instant::now();
            add(&kb, "Synthetic capture", at);
            start.elapsed().as_micros()
        })
        .collect();
    println!(
        "{}",
        json!({"notes":size,"capture_p95_us":p95(capture),
        "registry_and_state_ms":replay_ms,"rebuild_ms":rebuild_ms,"index_bytes":bytes,
        "first_lookup_us":first_us,"warm":times,"planner_user_bytes":planner_bytes})
    );
}

#[test]
fn bounded_planner() {
    let (_, mut k) = history(1000);
    let id = entity_id(EntityKind::Item, "Review inventory 999");
    k.entities.push(EntityRecord {
        batch: BatchId::new("b_alias"),
        status: Status::Confirmed,
        at: t0() + secs(60000),
        op: EntityOp::Alias {
            id,
            alias: "Kiểm kê cuối".into(),
        },
    });
    let reg = Registry::from_knowledge(&k);
    for (query, required) in [
        ("Topup voucher", "Topup voucher UI"),
        ("Kiểm kê cuối", "Review inventory 999"),
    ] {
        let req = ask::plan_request(query, &reg, t0().date_naive());
        let v: serde_json::Value = serde_json::from_str(&req.user).unwrap();
        let names = v["entities"].as_array().unwrap();
        assert!(names.len() <= 64 && serde_json::to_vec(names).unwrap().len() <= 8192);
        assert!(names.iter().any(|n| n.as_str() == Some(required)));
        assert_eq!(v["question"], query);
    }
}

#[test]
fn planner_limits_encoded_bytes() {
    let mut k = Knowledge::default();
    for i in 0..40 {
        let name = format!("Topup {} {i}", "ế\"".repeat(120));
        k.entities.push(EntityRecord {
            batch: BatchId::new("long"),
            at: t0(),
            status: Status::Confirmed,
            op: EntityOp::Create {
                id: entity_id(EntityKind::Item, &name),
                kind: EntityKind::Item,
                name,
            },
        });
    }
    let reg = Registry::from_knowledge(&k);
    let request = || ask::plan_request("Topup", &reg, t0().date_naive()).user;
    let first = request();
    assert_eq!(first, request());
    let v: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert!(!v["entities"].as_array().unwrap().is_empty());
    assert!(serde_json::to_vec(&v["entities"]).unwrap().len() <= 8192);
}

#[test]
fn older_project_items() {
    let (notes, k) = history(30);
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let mut n = notes[29].clone();
    n.id = NoteId::new("n_update");
    n.text = "Topup voucher feature stopped by compliance".into();
    let c = extract::gather(&k, &notes, &[n], &reg, &st, &Config::default());
    let has = |i: usize| c.entities.iter().any(|e| e.name == notes[i].text);
    assert!(has(0) && has(1));
    assert!(!has(2) && !has(3));
    assert!(c.open_items.is_empty());
}

#[test]
fn older_project_items_plural_requires_project_and_topic_in_one_note() {
    let title = "Sorting vouchers on miniapp Topup";
    let (notes, k) = history_with_sorting(30, title);
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let includes = |texts: &[&str]| {
        let batch: Vec<_> = texts
            .iter()
            .enumerate()
            .map(|(i, text)| Note {
                id: NoteId::new(format!("n_update_{i}")),
                text: (*text).into(),
                ..notes[29].clone()
            })
            .collect();
        extract::gather(&k, &notes, &batch, &reg, &st, &Config::default())
            .entities
            .iter()
            .any(|e| e.name == title)
    };
    assert!(includes(&["Topup voucher feature stopped by compliance"]));
    assert!(!includes(&["Topup", "Gift voucher"]));
}

#[test]
fn older_project_items_limit_preserves_explicit_mentions() {
    let (notes, k) = history(60);
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let batch = [
        Note {
            id: NoteId::new("n_ops"),
            text: "Ops inventory".into(),
            ..notes[58].clone()
        },
        Note {
            id: NoteId::new("n_topup"),
            text: "Topup voucher UI".into(),
            ..notes[59].clone()
        },
    ];
    let ctx = extract::gather(&k, &notes, &batch, &reg, &st, &Config::default());
    let items: Vec<_> = ctx
        .entities
        .iter()
        .filter(|e| e.kind == EntityKind::Item)
        .collect();
    assert_eq!(items.len(), 9);
    assert!(items.iter().any(|e| e.name == notes[0].text));
}

#[test]
fn older_project_items_rank_within_project_even_without_project_in_title() {
    let (notes, k) = history_with_sorting(180, "Sorting vouchers");
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let input = Note {
        id: NoteId::new("n_crowded"),
        text: "Topup voucher feature stopped by compliance, review inventory".into(),
        ..notes[179].clone()
    };
    // More than 64 Ops titles match both "review" and "inventory".
    let ctx = extract::gather(&k, &notes, &[input], &reg, &st, &Config::default());
    let items: Vec<_> = ctx
        .entities
        .iter()
        .filter(|e| e.kind == EntityKind::Item)
        .collect();
    assert_eq!(items.len(), 2);
    assert!(items.iter().any(|e| e.name == notes[1].text));
}
#[test]
#[ignore = "phase 1 release comparison"]
fn foundation_cost() {
    use pith_core::memory::Memory;
    for size in [1000,10_000,100_000] {
        let (_d,kb) = setup();
        let (mut notes,mut k) = history(size);
        let old = Memory::from_parts(notes.clone(),k.clone());
        index::rebuild(&kb,&k,&notes,&old.st).unwrap();
        let start = Instant::now();
        let req = ask::plan_request("Topup voucher",&old.reg,t0().date_naive());
        let planner_us = start.elapsed().as_micros();
        assert!(req.user.len() <= 8512);
        let mut f = old.st.facts[&FactId::new("f_00000000")].clone();
        let mut n = notes[0].clone();
        n.id = NoteId::new("n_changed");
        n.text = "Topup voucher UI blocked".into();
        n.captured_at = notes.last().unwrap().captured_at + secs(1);
        f.id = FactId::new("f_changed");
        f.batch = BatchId::new("b_changed");
        f.note = n.id.clone();
        f.at = n.captured_at;
        f.when = Some(When::Day(n.captured_at.date_naive()));
        f.quote = n.text.clone();
        if let FactBody::Item { op,to_status,.. } = &mut f.body {
            *op = ItemOp::Status;
            *to_status = Some(ItemStatus::Blocked);
        }
        k.batch_ends.insert(f.batch.clone(), f.at);
        k.filed.push(FiledLine { note:f.note.clone(), batch:f.batch.clone(),
                                outcome:Outcome::Filed, at:f.at });
        k.records.push(Record::Fact(f));
        notes.push(n);
        let start = Instant::now();
        let reg = Registry::from_knowledge(&k);
        let (next,folded) = state::advance(&old,&k,&notes,&reg);
        let advance_us = start.elapsed().as_micros();
        assert_eq!(next,state::compute(&k,&notes,&reg));
        assert_eq!(folded,2);
        let after = Memory { notes, k, reg, st: next };
        let mut before = old;
        before.notes.push(after.notes.last().unwrap().clone());
        let start = Instant::now();
        let writes = index::append_locked(&kb,&before,&after).unwrap();
        let refresh_us = start.elapsed().as_micros();
        assert_eq!(writes,Some(3));
        assert_eq!(index::append_locked(&kb,&before,&after).unwrap(),None);
        assert_eq!(index::refresh_locked(&kb,&after.k,&after.notes,&after.st).unwrap(),Some(0));
        println!("{}", json!({"notes_before":size,"planner_us":planner_us,
            "planner_bytes":req.user.len(),"advance_us":advance_us,"folded":folded,
            "refresh_us":refresh_us,"changed_rows":writes}));
    }
}

#[test]
#[ignore = "disk and cache comparison"]
fn disk_cost() {
    use pith_core::{inbox, memory::Memory, store};

    let (_dir, kb) = setup();
    // KB initialization already committed the owner's identity and aliases.
    let mut expected_k = store::load(&kb).unwrap();
    let (mut notes, mut k) = history(1_000);
    let batch = BatchId::new("b_disk");
    for (i, note) in notes.iter_mut().enumerate() {
        *note = add(&kb, &note.text, note.captured_at);
        let Record::Fact(fact) = &mut k.records[i] else {
            panic!("expected one fact per note");
        };
        fact.note = note.id.clone();
        fact.batch = batch.clone();
        k.filed[i].note = note.id.clone();
        k.filed[i].batch = batch.clone();
    }
    for entity in &mut k.entities {
        entity.batch = batch.clone();
    }
    let end = notes.last().unwrap().captured_at;
    store::append_batch(&kb, &batch, &k.records, &k.entities, &k.filed, end).unwrap();
    expected_k.records.extend(k.records);
    expected_k.entities.extend(k.entities);
    expected_k.filed.extend(k.filed);
    expected_k.batch_ends.insert(batch, end);

    let start = Instant::now();
    let loaded_notes = inbox::read_all(&kb).unwrap();
    let loaded_k = store::load(&kb).unwrap();
    let disk_us = start.elapsed().as_micros();
    assert_eq!(loaded_notes, notes);
    assert_eq!(loaded_k, expected_k);
    let expected = Memory::from_parts(loaded_notes, loaded_k);

    let start = Instant::now();
    let first = Memory::shared(&kb).unwrap();
    let first_us = start.elapsed().as_micros();
    let start = Instant::now();
    let warm = Memory::shared(&kb).unwrap();
    let warm_us = start.elapsed().as_micros();
    assert!(std::sync::Arc::ptr_eq(&first, &warm));
    assert_eq!(warm.st, expected.st);
    println!(
        "{}",
        json!({"disk_notes":notes.len(),"disk_us":disk_us,
               "first_us":first_us,"warm_us":warm_us})
    );
}
