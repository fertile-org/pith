mod common;
use common::{add, secs, setup, t0};
use pith_core::{
    ask::{self, Mode, QueryPlan},
    assertions::{
        Assertion, AssertionBody, AssertionOrigin, AssertionSource, DecisionAction, VERSION,
    },
    config::Config,
    entities::{entity_id, EntityKind, EntityOp, EntityRecord, Registry},
    extract,
    feedback::MemoryFilter,
    filer,
    ids::{new_assertion_id, BatchId, FactId, NoteId},
    inbox::{self, Note},
    index::{self, Index},
    kb::Kb,
    memory::{self, Memory},
    records::*,
    state,
    store::{self, Knowledge},
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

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
    history_with_sorting(size, "Harbor voucher sorting")
}

fn history_with_sorting(size: usize, sorting: &str) -> (Vec<Note>, Knowledge) {
    assert!(size >= 30);
    let mut notes = Vec::with_capacity(size);
    let mut k = Knowledge::default();
    let mut projects = BTreeSet::new();
    for i in 0..size {
        let (project, title) = match i {
            0 => ("Harbor", "Harbor voucher UI".to_owned()),
            1 => ("Harbor", sorting.to_owned()),
            2 => ("Meadow", "Meadow voucher UI".to_owned()),
            3 => ("Harbor", "Harbor login".to_owned()),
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
        ("literal", "Harbor voucher UI", vec![0], vec![2]),
        ("topic", "Harbor voucher", vec![0, 1], vec![2, 3]),
        (
            "filing",
            "Harbor voucher feature stopped by compliance",
            vec![0, 1],
            vec![2],
        ),
        ("mixed", "Voucher Harbor bị chặn", vec![0, 1], vec![2]),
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
    let planner_bytes = ask::plan_request("Harbor voucher", &reg, t0().date_naive())
        .user
        .len();
    let idx = Index::open(&kb).unwrap();
    let start = Instant::now();
    assert!(!lookup(&idx, &st, &reg, "Harbor voucher").is_empty());
    let first_us = start.elapsed().as_micros();
    let mut times = Vec::new();
    for term in [
        "Harbor voucher",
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
        ("Harbor voucher", "Harbor voucher UI"),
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
        let name = format!("Harbor {} {i}", "ế\"".repeat(120));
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
    let request = || ask::plan_request("Harbor", &reg, t0().date_naive()).user;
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
    n.text = "Harbor voucher feature stopped by compliance".into();
    let c = extract::gather(&k, &notes, &[n], &reg, &st, &Config::default());
    let has = |i: usize| c.entities.iter().any(|e| e.name == notes[i].text);
    assert!(has(0) && has(1));
    assert!(!has(2) && !has(3));
    assert!(c.open_items.is_empty());
}

#[test]
fn older_project_items_plural_requires_project_and_topic_in_one_note() {
    let title = "Sorting vouchers on miniapp Harbor";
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
    assert!(includes(&["Harbor voucher feature stopped by compliance"]));
    assert!(!includes(&["Harbor", "Meadow voucher"]));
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
            id: NoteId::new("n_harbor"),
            text: "Harbor voucher UI".into(),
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
        text: "Harbor voucher feature stopped by compliance, review inventory".into(),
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
        let req = ask::plan_request("Harbor voucher",&old.reg,t0().date_naive());
        let planner_us = start.elapsed().as_micros();
        assert!(req.user.len() <= 8512);
        let mut f = old.st.facts[&FactId::new("f_00000000")].clone();
        let mut n = notes[0].clone();
        n.id = NoteId::new("n_changed");
        n.text = "Harbor voucher UI blocked".into();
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

fn p50(samples: Vec<u128>) -> u128 {
    percentile(samples, 50)
}

fn percentile(mut samples: Vec<u128>, pct: usize) -> u128 {
    samples.sort_unstable();
    samples[(samples.len() * pct).div_ceil(100) - 1]
}

fn rss_bytes() -> u64 {
    let pid = std::process::id();
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        * 1024
}

fn note_rss(peak: &mut u64) {
    *peak = (*peak).max(rss_bytes());
}

fn index_file_bytes(kb: &Kb) -> (u64, u64) {
    let dir = kb.pith_dir();
    let main = std::fs::metadata(dir.join("index.sqlite"))
        .map(|meta| meta.len())
        .unwrap_or(0);
    let sidecar = ["index.sqlite-wal", "index.sqlite-shm"]
        .into_iter()
        .map(|name| {
            std::fs::metadata(dir.join(name))
                .map(|meta| meta.len())
                .unwrap_or(0)
        })
        .sum();
    (main, sidecar)
}

/// Prepared disposable stores for the Phase 2 release probe. Histories are
/// written through the real inbox and completed device batches. This does not
/// measure model quality.
#[test]
#[ignore = "phase 2 release speed probe"]
fn phase2_speed() {
    let format = std::env::var("PITH_SPEED_FORMAT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2);
    let sizes: Vec<usize> = std::env::var("PITH_SPEED_SIZES")
        .unwrap_or_else(|_| "1000,10000,100000".into())
        .split(',')
        .map(|part| part.parse().unwrap())
        .collect();
    let prep_limit = Duration::from_secs(
        std::env::var("PITH_SPEED_PREP_LIMIT_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(3600),
    );
    println!(
        "{}",
        json!({
            "probe":"phase2_speed",
            "format":format,
            "shape":{
                "notes_per_completed_batch":50,
                "projects":["Harbor","Meadow","Travel","Ops"],
                "feature_parents":4,
                "alias_every":50,
                "link_every":20,
                "confirmed_share_of_links":"half, even indices",
                "unconfirmed_share_of_links":"half, odd indices, kept for preview",
                "correction_every":50,
                "corrections_per_batch":50,
                "link_kind":"part_of",
                "correction":"owner replace create fact with blocked status",
                "warm_retrieve":"Memory::shared + memory::consistent + Memory::retrieve Search inventory"
            }
        })
    );
    for size in sizes {
        measure_phase2(size, format, prep_limit);
    }
}

fn measure_phase2(size: usize, format: u32, prep_limit: Duration) {
    let (_dir, kb) = setup();
    if format == 2 {
        std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    }
    let mut peak_rss = rss_bytes();
    let prep_start = Instant::now();
    let prepared = prepare_store(&kb, size, format, prep_start, prep_limit);
    let prep_ms = prep_start.elapsed().as_millis();
    note_rss(&mut peak_rss);
    let Some(prepared) = prepared else {
        println!(
            "{}",
            json!({
                "notes":size,
                "format":format,
                "prep_incomplete":true,
                "prep_ms":prep_ms
            })
        );
        return;
    };
    let start = Instant::now();
    filer::rebuild(&kb).unwrap();
    let prep_rebuild_us = start.elapsed().as_micros();
    note_rss(&mut peak_rss);

    let start = Instant::now();
    let cold = Memory::load(&kb).unwrap();
    let cold_load_us = start.elapsed().as_micros();
    drop(cold);
    note_rss(&mut peak_rss);

    let capture = (0..100)
        .map(|i| {
            let at = t0() + secs(200_000 + i);
            let start = Instant::now();
            inbox::append(&kb, "Synthetic capture", at).unwrap();
            start.elapsed().as_micros()
        })
        .collect::<Vec<_>>();
    note_rss(&mut peak_rss);

    // Captures change the inbox, so the next consistent read refreshes the index.
    let start = Instant::now();
    drop(memory::consistent(&kb).unwrap());
    let capture_catchup_us = start.elapsed().as_micros();
    note_rss(&mut peak_rss);

    let retrieve_plan = QueryPlan {
        entities: vec![],
        types: vec![],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        mode: Mode::Search,
        terms: vec!["inventory".into()],
    };
    let budget = Config::default().bundle_budget_tokens;
    let mut retrieve = Vec::new();
    let mut retrieve_load = Vec::new();
    let mut retrieve_fresh = Vec::new();
    let mut retrieve_bundle = Vec::new();
    for _ in 0..100 {
        let start = Instant::now();
        let loaded = Memory::shared(&kb).unwrap();
        retrieve_load.push(start.elapsed().as_micros());
        let start_fresh = Instant::now();
        let (current, idx) = memory::consistent(&kb).unwrap();
        retrieve_fresh.push(start_fresh.elapsed().as_micros());
        let start_bundle = Instant::now();
        let bundle = current.retrieve(&idx, &retrieve_plan, budget).unwrap();
        retrieve_bundle.push(start_bundle.elapsed().as_micros());
        retrieve.push(start.elapsed().as_micros());
        std::hint::black_box((loaded.notes.len(), bundle.items.len()));
        drop(idx);
        drop(current);
        drop(loaded);
    }
    note_rss(&mut peak_rss);

    let filing_note = Note {
        id: NoteId::new("n_20261212_speedfiling1"),
        device: kb.device.clone(),
        captured_at: t0() + secs(300_000),
        text: "Harbor voucher feature stopped by compliance".into(),
    };
    let start = Instant::now();
    let filing_mem = Memory::shared(&kb).unwrap();
    let filing_ctx = filing_mem.filing(std::slice::from_ref(&filing_note), &Config::default());
    let filing_us = start.elapsed().as_micros();
    std::hint::black_box(filing_ctx.entities.len());
    drop(filing_mem);
    note_rss(&mut peak_rss);

    let new_note = inbox::append(
        &kb,
        "Ops: Inventory audit extra (done)",
        t0() + secs(400_000),
    )
    .unwrap();
    let batch = BatchId::new("b_speed_incremental");
    let item = entity_id(EntityKind::Item, "Inventory audit extra");
    let at = new_note.captured_at;
    let start = Instant::now();
    store::append_batch(
        &kb,
        &batch,
        &[Record::Fact(Fact {
            id: FactId::new("f_speed_incremental"),
            note: new_note.id.clone(),
            batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Create,
                item: item.clone(),
                project: Some(entity_id(EntityKind::Project, "Ops")),
                to_status: Some(ItemStatus::Done),
                to: None,
                due: None,
                text: None,
            },
            when: Some(When::Day(at.date_naive())),
            when_text: None,
            quote: new_note.text.clone(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "speed probe".into(),
            at,
        })],
        &[EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Create {
                id: item,
                kind: EntityKind::Item,
                name: "Inventory audit extra".into(),
            },
            status: Status::Confirmed,
            at,
        }],
        &[FiledLine {
            note: new_note.id,
            batch: batch.clone(),
            outcome: Outcome::Filed,
            at,
        }],
        at,
    )
    .unwrap();
    let incremental_write_us = start.elapsed().as_micros();
    let start = Instant::now();
    let after = Memory::shared(&kb).unwrap();
    let incremental_load_us = start.elapsed().as_micros();
    let start = Instant::now();
    let refreshed = index::refresh_locked(&kb, &after.k, &after.notes, &after.st).unwrap();
    let incremental_index_us = start.elapsed().as_micros();
    std::hint::black_box((after.notes.len(), refreshed));
    drop(after);
    note_rss(&mut peak_rss);

    let start = Instant::now();
    filer::rebuild(&kb).unwrap();
    let rebuild_us = start.elapsed().as_micros();
    note_rss(&mut peak_rss);

    let start = Instant::now();
    let listed = Memory::shared(&kb).unwrap();
    let rows = listed.memory_entries(&MemoryFilter::default());
    let memory_list_us = start.elapsed().as_micros();
    let preview_ids = prepared.preview_ids;
    let start_preview = Instant::now();
    let preview = if preview_ids.is_empty() {
        None
    } else {
        Some(listed.decision_preview(&preview_ids).unwrap())
    };
    let memory_preview_us = start_preview.elapsed().as_micros();
    std::hint::black_box((rows.len(), preview.as_ref().map(|p| p.candidate_ids.len())));
    drop(listed);
    note_rss(&mut peak_rss);

    let (index_bytes, index_sidecar_bytes) = index_file_bytes(&kb);
    println!(
        "{}",
        json!({
            "notes": size,
            "format": format,
            "prep_ms": prep_ms,
            "prep_rebuild_us": prep_rebuild_us,
            "batches": prepared.batches,
            "aliases": prepared.aliases,
            "links": prepared.links,
            "confirmed_links": prepared.confirmed_links,
            "corrections": prepared.corrections,
            "cold_load_us": cold_load_us,
            "capture_p50_us": p50(capture.clone()),
            "capture_p95_us": p95(capture),
            "capture_catchup_us": capture_catchup_us,
            "retrieve_p50_us": p50(retrieve.clone()),
            "retrieve_p95_us": p95(retrieve),
            "retrieve_load_p50_us": p50(retrieve_load.clone()),
            "retrieve_load_p95_us": p95(retrieve_load),
            "retrieve_consistent_p50_us": p50(retrieve_fresh.clone()),
            "retrieve_consistent_p95_us": p95(retrieve_fresh),
            "retrieve_bundle_p50_us": p50(retrieve_bundle.clone()),
            "retrieve_bundle_p95_us": p95(retrieve_bundle),
            "filing_us": filing_us,
            "incremental_write_us": incremental_write_us,
            "incremental_load_us": incremental_load_us,
            "incremental_index_us": incremental_index_us,
            "rebuild_us": rebuild_us,
            "memory_list_us": memory_list_us,
            "memory_list_rows": rows.len(),
            "memory_preview_us": memory_preview_us,
            "index_bytes": index_bytes,
            "index_sidecar_bytes": index_sidecar_bytes,
            "rss_bytes": rss_bytes(),
            "peak_rss_bytes": peak_rss,
        })
    );
}

struct Prepared {
    batches: usize,
    aliases: usize,
    links: usize,
    confirmed_links: usize,
    corrections: usize,
    preview_ids: Vec<pith_core::ids::AssertionId>,
}

fn prepare_store(
    kb: &Kb,
    size: usize,
    format: u32,
    started: Instant,
    limit: Duration,
) -> Option<Prepared> {
    const BATCH: usize = 50;
    let projects = ["Harbor", "Meadow", "Travel", "Ops"];
    let mut aliases = 0;
    let mut links = 0;
    let mut confirmed_links = 0;
    let mut corrections = 0;
    let mut batches = 0;
    let mut preview_ids = Vec::new();
    let mut correction_targets = Vec::new();

    let seed_at = t0();
    let seed_batch = BatchId::new("b_speed_seed");
    let mut seed_entities = Vec::new();
    for project in projects {
        seed_entities.push(EntityRecord {
            batch: seed_batch.clone(),
            op: EntityOp::Create {
                id: entity_id(EntityKind::Project, project),
                kind: EntityKind::Project,
                name: project.into(),
            },
            status: Status::Confirmed,
            at: seed_at,
        });
        seed_entities.push(EntityRecord {
            batch: seed_batch.clone(),
            op: EntityOp::Create {
                id: entity_id(EntityKind::Item, &format!("{project} feature")),
                kind: EntityKind::Item,
                name: format!("{project} feature"),
            },
            status: Status::Confirmed,
            at: seed_at,
        });
    }
    store::append_batch(kb, &seed_batch, &[], &seed_entities, &[], seed_at).unwrap();
    batches += 1;

    let parent_batch = BatchId::new("b_speed_parents");
    let mut parent_records = Vec::new();
    let mut parent_filed = Vec::new();
    for (offset, project) in projects.iter().enumerate() {
        let at = seed_at + secs(offset as i64 + 1);
        let title = format!("{project} feature");
        let note = inbox::append(kb, &format!("{project}: {title} (in progress)"), at).unwrap();
        parent_records.push(Record::Fact(Fact {
            id: FactId::new(format!("f_speed_parent_{offset}")),
            note: note.id.clone(),
            batch: parent_batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Create,
                item: entity_id(EntityKind::Item, &title),
                project: Some(entity_id(EntityKind::Project, project)),
                to_status: Some(ItemStatus::InProgress),
                to: None,
                due: None,
                text: None,
            },
            when: Some(When::Day(at.date_naive())),
            when_text: None,
            quote: note.text.clone(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "speed probe".into(),
            at,
        }));
        parent_filed.push(FiledLine {
            note: note.id,
            batch: parent_batch.clone(),
            outcome: Outcome::Filed,
            at,
        });
    }
    store::append_batch(
        kb,
        &parent_batch,
        &parent_records,
        &[],
        &parent_filed,
        seed_at + secs(4),
    )
    .unwrap();
    batches += 1;

    let mut pending_notes = Vec::new();
    let mut pending_records = Vec::new();
    let mut pending_entities = Vec::new();
    let mut pending_filed = Vec::new();
    let mut pending_assertions = Vec::new();
    let mut batch_index = 0;

    let flush = |kb: &Kb,
                 batch_index: &mut usize,
                 notes: &mut Vec<Note>,
                 records: &mut Vec<Record>,
                 entities: &mut Vec<EntityRecord>,
                 filed: &mut Vec<FiledLine>,
                 assertions: &mut Vec<Assertion>,
                 batches: &mut usize,
                 preview_ids: &mut Vec<pith_core::ids::AssertionId>,
                 confirmed_links: &mut usize| {
        if notes.is_empty() {
            return;
        }
        let batch = BatchId::new(format!("b_speed_{batch_index:08}"));
        *batch_index += 1;
        let at = notes.last().unwrap().captured_at;
        for record in records.iter_mut() {
            if let Record::Fact(fact) = record {
                fact.batch = batch.clone();
            }
        }
        for entity in entities.iter_mut() {
            entity.batch = batch.clone();
        }
        for line in filed.iter_mut() {
            line.batch = batch.clone();
        }
        for assertion in assertions.iter_mut() {
            assertion.batch = batch.clone();
        }
        store::append_batch_with_assertions(kb, &batch, records, entities, filed, assertions, at)
            .unwrap();
        *batches += 1;
        if format == 2 && !assertions.is_empty() {
            let decision_batch = BatchId::new(format!("b_speed_dec_{batch_index:08}"));
            *batch_index += 1;
            let confirm: Vec<_> = assertions
                .iter()
                .enumerate()
                .filter(|(i, _)| i % 2 == 0)
                .map(|(_, assertion)| assertion.id.clone())
                .collect();
            let keep: Vec<_> = assertions
                .iter()
                .enumerate()
                .filter(|(i, _)| i % 2 == 1)
                .map(|(_, assertion)| assertion.id.clone())
                .collect();
            preview_ids.extend(keep);
            if !confirm.is_empty() {
                *confirmed_links += confirm.len();
                let decision = Assertion {
                    v: VERSION,
                    id: new_assertion_id(),
                    device: kb.device.clone(),
                    batch: decision_batch.clone(),
                    at: at + secs(1),
                    origin: AssertionOrigin::Owner,
                    status: Status::Confirmed,
                    project: None,
                    generated_from: None,
                    body: AssertionBody::Decision {
                        action: DecisionAction::Confirm,
                        targets: confirm,
                        predecessor_heads: vec![],
                        exclusion: None,
                    },
                    valid_from: None,
                    valid_until: None,
                    sources: vec![],
                    depends_on: vec![],
                    replaces: vec![],
                };
                store::append_batch_with_assertions(
                    kb,
                    &decision_batch,
                    &[],
                    &[],
                    &[],
                    std::slice::from_ref(&decision),
                    at + secs(1),
                )
                .unwrap();
                *batches += 1;
            }
        }
        notes.clear();
        records.clear();
        entities.clear();
        filed.clear();
        assertions.clear();
    };

    for i in 0..size {
        if started.elapsed() > limit {
            println!(
                "{}",
                json!({
                    "prep_incomplete": true,
                    "notes_written": i,
                    "elapsed_ms": started.elapsed().as_millis(),
                    "notes_per_sec": (i as f64) / started.elapsed().as_secs_f64().max(0.001)
                })
            );
            return None;
        }
        let (project, title) = match i {
            0 => ("Harbor", "Harbor voucher UI".to_owned()),
            1 => ("Harbor", "Harbor voucher sorting".to_owned()),
            2 => ("Meadow", "Meadow voucher UI".to_owned()),
            3 => ("Harbor", "Harbor login".to_owned()),
            4 => ("Travel", "Duyệt chi phí công tác".to_owned()),
            5 => ("Travel", "Đặt vé máy bay".to_owned()),
            _ if i % 2 == 0 => ("Ops", format!("Kiểm tra báo cáo {i}")),
            _ => ("Ops", format!("Review inventory {i}")),
        };
        let at = t0() + secs(60 * (i as i64 + 1));
        let note = inbox::append(kb, &format!("{project}: {title} (done)"), at).unwrap();
        let item = entity_id(EntityKind::Item, &title);
        let project_id = entity_id(EntityKind::Project, project);
        pending_entities.push(EntityRecord {
            batch: BatchId::new("b_pending"),
            op: EntityOp::Create {
                id: item.clone(),
                kind: EntityKind::Item,
                name: title.clone(),
            },
            status: Status::Confirmed,
            at,
        });
        if i % 50 == 0 {
            pending_entities.push(EntityRecord {
                batch: BatchId::new("b_pending"),
                op: EntityOp::Alias {
                    id: item.clone(),
                    alias: format!("alias {i}"),
                },
                status: Status::Confirmed,
                at,
            });
            aliases += 1;
        }
        let fact_id = FactId::new(format!("f_speed_{i:08}"));
        pending_records.push(Record::Fact(Fact {
            id: fact_id.clone(),
            note: note.id.clone(),
            batch: BatchId::new("b_pending"),
            body: FactBody::Item {
                op: ItemOp::Create,
                item: item.clone(),
                project: Some(project_id.clone()),
                to_status: Some(ItemStatus::Done),
                to: None,
                due: None,
                text: None,
            },
            when: Some(When::Day(at.date_naive())),
            when_text: None,
            quote: note.text.clone(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "speed probe".into(),
            at,
        }));
        pending_filed.push(FiledLine {
            note: note.id.clone(),
            batch: BatchId::new("b_pending"),
            outcome: Outcome::Filed,
            at,
        });
        if format == 2 && i % 20 == 0 {
            let parent = entity_id(EntityKind::Item, &format!("{project} feature"));
            let assertion = Assertion {
                v: VERSION,
                id: new_assertion_id(),
                device: kb.device.clone(),
                batch: BatchId::new("b_pending"),
                at,
                origin: AssertionOrigin::Inference,
                status: Status::Unconfirmed,
                project: Some(project_id.clone()),
                generated_from: Some(note.id.clone()),
                body: AssertionBody::PartOf {
                    from: item.clone(),
                    to: parent,
                },
                valid_from: None,
                valid_until: None,
                sources: vec![AssertionSource {
                    note: note.id.clone(),
                    fact: Some(fact_id.clone()),
                    quote: note.text.clone(),
                }],
                depends_on: vec![],
                replaces: vec![],
            };
            pending_assertions.push(assertion);
            links += 1;
        }
        if i % 50 == 0 {
            correction_targets.push((fact_id, item.clone(), project_id.clone()));
        }
        pending_notes.push(note);
        if pending_notes.len() == BATCH {
            flush(
                kb,
                &mut batch_index,
                &mut pending_notes,
                &mut pending_records,
                &mut pending_entities,
                &mut pending_filed,
                &mut pending_assertions,
                &mut batches,
                &mut preview_ids,
                &mut confirmed_links,
            );
            if i % 1000 == 999 {
                println!(
                    "{}",
                    json!({
                        "prep_progress": i + 1,
                        "target": size,
                        "elapsed_ms": started.elapsed().as_millis()
                    })
                );
            }
        }
    }
    flush(
        kb,
        &mut batch_index,
        &mut pending_notes,
        &mut pending_records,
        &mut pending_entities,
        &mut pending_filed,
        &mut pending_assertions,
        &mut batches,
        &mut preview_ids,
        &mut confirmed_links,
    );

    for (chunk, group) in correction_targets.chunks(BATCH).enumerate() {
        if started.elapsed() > limit {
            println!(
                "{}",
                json!({
                    "prep_incomplete": true,
                    "notes_written": size,
                    "corrections_written": corrections,
                    "elapsed_ms": started.elapsed().as_millis()
                })
            );
            return None;
        }
        let batch = BatchId::new(format!("b_speed_corr_{chunk:08}"));
        let at = t0() + secs(100_000 + chunk as i64);
        let records: Vec<_> = group
            .iter()
            .enumerate()
            .map(|(offset, (fact, item, project))| {
                Record::Correction(Correction {
                    id: FactId::new(format!("c_speed_{chunk:04}_{offset:02}")),
                    batch: batch.clone(),
                    op: CorrectionOp::Replace {
                        fact: fact.clone(),
                        with: FactBody::Item {
                            op: ItemOp::Status,
                            item: item.clone(),
                            project: Some(project.clone()),
                            to_status: Some(ItemStatus::Blocked),
                            to: None,
                            due: None,
                            text: None,
                        },
                        when: None,
                    },
                    source: CorrectionSource::Owner,
                    status: Status::Confirmed,
                    resolves: None,
                    at,
                })
            })
            .collect();
        store::append_batch(kb, &batch, &records, &[], &[], at).unwrap();
        corrections += records.len();
        batches += 1;
    }

    if preview_ids.len() > 8 {
        preview_ids.truncate(8);
    }
    Some(Prepared {
        batches,
        aliases,
        links,
        confirmed_links,
        corrections,
        preview_ids,
    })
}
