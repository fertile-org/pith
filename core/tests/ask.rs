mod common;

use chrono::NaiveDate;
use common::*;
use pith_core::ask::{self, Answer, Bundle, BundleItem, Claim, Flag, Mode, QueryPlan};
use pith_core::config::Config;
use pith_core::entities::Registry;
use pith_core::filer;
use pith_core::ids::{new_fact_id, BatchId, FactId, NoteId};
use pith_core::index::Index;
use pith_core::inbox;
use pith_core::kb::Kb;
use pith_core::llm::replay::Replay;
use pith_core::llm::{JsonRequest, Model, ModelError};
use pith_core::records::*;
use pith_core::{state, store};
use serde_json::{json, Value};

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn item(id: &str, text: &str, quote: Option<&str>, date: Option<&str>, confirmed: bool) -> BundleItem {
    BundleItem {
        id: id.into(),
        kind: if id.starts_with("row:") { "row" } else { "fact" }.into(),
        text: text.into(),
        quote: quote.map(str::to_string),
        date: date.map(d),
        confirmed,
        facts: vec![],
        fields: None,
    }
}

fn bundle(items: Vec<BundleItem>) -> Bundle {
    Bundle { items, truncated: None }
}

fn answer(claims: Vec<(&str, Vec<&str>)>) -> Answer {
    Answer {
        summary: "s".into(),
        summary_flag: None,
        claims: claims
            .into_iter()
            .map(|(t, c)| Claim { text: t.into(), cites: c.into_iter().map(String::from).collect(), flag: None })
            .collect(),
        suggested_view: String::new(),
        data: Value::Null,
    }
}

fn flags(b: &Bundle, claims: Vec<(&str, Vec<&str>)>) -> Vec<Option<Flag>> {
    ask::verify(answer(claims), b).claims.into_iter().map(|c| c.flag).collect()
}

fn plan(entities: &[&str], types: &[&str], mode: Mode) -> QueryPlan {
    QueryPlan {
        entities: entities.iter().map(|s| s.to_string()).collect(),
        types: types.iter().map(|s| s.to_string()).collect(),
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        mode,
        terms: vec![],
    }
}

#[test]
fn verify_flags_missing_cite() {
    let b = bundle(vec![item("f_1", "x", Some("x"), None, true)]);
    assert_eq!(flags(&b, vec![("Alex owns it", vec![])]), vec![Some(Flag::Unsupported)]);
}

#[test]
fn verify_flags_fake_cite() {
    let b = bundle(vec![item("f_1", "x", Some("x"), None, true)]);
    assert_eq!(flags(&b, vec![("Alex owns it", vec!["f_nope"]), ("ok", vec!["f_1", "f_nope"])]), vec![
        Some(Flag::Unsupported),
        Some(Flag::Unsupported)
    ]);
}

#[test]
fn verify_flags_number_not_in_source() {
    let b = bundle(vec![item("f_1", "metric latency 40", Some("latency is down 40%"), None, true)]);
    assert_eq!(flags(&b, vec![("latency down 50%", vec!["f_1"])]), vec![Some(Flag::Unsupported)]);
    assert_eq!(flags(&b, vec![("latency down 40%", vec!["f_1"])]), vec![None]);
}

#[test]
fn verify_numbers_are_whole_tokens_and_decimal_separators_interchange() {
    let b = bundle(vec![item("f_1", "ABC-1406 has 40 open and 3,5 days", Some("q"), None, true)]);
    assert_eq!(flags(&b, vec![("4 open", vec!["f_1"])]), vec![Some(Flag::Unsupported)]);
    assert_eq!(flags(&b, vec![("40 open", vec!["f_1"])]), vec![None]);
    assert_eq!(flags(&b, vec![("1406", vec!["f_1"])]), vec![None]);
    assert_eq!(flags(&b, vec![("3.5 days", vec!["f_1"])]), vec![None]);
    assert_eq!(flags(&b, vec![("3 days", vec!["f_1"])]), vec![Some(Flag::Unsupported)]);
}

#[test]
fn verify_checks_iso_and_day_month_dates() {
    let b = bundle(vec![
        item("f_1", "shipped", Some("shipped on 15/12 as planned"), Some("2026-12-02"), true),
        item("f_2", "due 2026-12-05", Some("q"), None, true),
    ]);
    // ISO date matches a cited item's date field or text.
    assert_eq!(flags(&b, vec![("started 2026-12-02", vec!["f_1"])]), vec![None]);
    assert_eq!(flags(&b, vec![("due 2026-12-05", vec!["f_2"])]), vec![None]);
    assert_eq!(flags(&b, vec![("due 2026-12-06", vec!["f_2"])]), vec![Some(Flag::Unsupported)]);
    // d/m dates match source text; the digits are not also checked as numbers.
    assert_eq!(flags(&b, vec![("shipped 15/12", vec!["f_1"])]), vec![None]);
    assert_eq!(flags(&b, vec![("shipped 16/12", vec!["f_1"])]), vec![Some(Flag::Unsupported)]);
}

#[test]
fn verify_marks_unconfirmed_source() {
    let b = bundle(vec![
        item("row:item/abc-1", "ABC-1: owner Alex", None, None, false),
        item("f_2", "x", Some("x"), None, true),
    ]);
    assert_eq!(
        flags(&b, vec![("Alex has it", vec!["row:item/abc-1"]), ("fine", vec!["f_2"]), ("mixed", vec!["f_2", "row:item/abc-1"])]),
        vec![Some(Flag::Unconfirmed), None, Some(Flag::Unconfirmed)]
    );
}

/// A KB with ABC-1 owned by Alex and DEF-2 owned by Lan; everything unconfirmed.
fn filed_kb() -> (tempfile::TempDir, Kb) {
    let (dir, kb) = setup();
    let notes = vec![
        add(&kb, "Alex is fixing ABC-1 the login bug by Friday", t0()),
        add(&kb, "Lan takes DEF-2 the export job, down 40% in latency", t0() + secs(1)),
    ];
    let reply = json!({"notes":[
        {"note": notes[0].id, "no_facts": false, "corrections": [], "facts": [
            {"type":"item","op":"create","item":"ABC-1","text":"Fix the login bug","quote":"fixing ABC-1 the login bug"},
            {"type":"item","op":"assign","item":"ABC-1","to":"Alex","quote":"Alex is fixing"}]},
        {"note": notes[1].id, "no_facts": false, "corrections": [], "facts": [
            {"type":"item","op":"create","item":"DEF-2","text":"Export job","quote":"DEF-2 the export job"},
            {"type":"item","op":"assign","item":"DEF-2","to":"Lan","quote":"Lan takes DEF-2"}]}
    ]});
    let report = file(&kb, &dir.path().join("rec"), &notes, reply, t0() + secs(600));
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    (dir, kb)
}

struct Loaded {
    reg: Registry,
    st: state::State,
    idx: Index,
}

fn load(kb: &Kb) -> Loaded {
    let notes = inbox::read_all(kb).unwrap();
    let k = store::load(kb).unwrap();
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    Loaded { reg, st, idx: Index::open(kb).unwrap() }
}

#[test]
fn retrieve_current_uses_state_rows() {
    let (_d, kb) = filed_kb();
    let l = load(&kb);
    let b = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&["ABC-1"], &["item"], Mode::Current), &[], 30_000);
    assert_eq!(b.items.len(), 1, "{:?}", b.items);
    let it = &b.items[0];
    assert_eq!(it.id, "row:item/abc-1");
    assert_eq!(it.kind, "row");
    assert!(it.text.starts_with("ABC-1: owner Alex, in_progress since 2026-12-12"), "{}", it.text);
    assert!(!it.confirmed);
    assert!(!it.facts.is_empty());
    // No planned entities and no types: every item row.
    let all = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&[], &[], Mode::Current), &[], 30_000);
    assert_eq!(all.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["row:item/abc-1", "row:item/def-2"]);
    // A person selects the items they own.
    let alex = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&["Alex"], &["item"], Mode::Current), &[], 30_000);
    assert_eq!(alex.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["row:item/abc-1"]);
}

#[test]
fn retrieve_history_uses_facts_and_search_uses_terms() {
    let (_d, kb) = filed_kb();
    let l = load(&kb);
    let h = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&["DEF-2"], &["item"], Mode::History), &[], 30_000);
    assert!(!h.items.is_empty());
    assert!(h.items.iter().all(|i| i.kind == "fact" && i.id.starts_with("f_") && i.quote.is_some()), "{:?}", h.items);
    let mut p = plan(&[], &[], Mode::Search);
    p.terms = vec!["export".into()];
    let s = ask::retrieve(&l.idx, &l.st, &l.reg, &p, &[], 30_000);
    assert!(s.items.iter().any(|i| i.kind == "note" && i.text.contains("DEF-2") && !i.confirmed), "{:?}", s.items);
}

#[test]
fn retrieve_includes_matching_unfiled_note() {
    let (_d, kb) = filed_kb();
    let waiting = add(&kb, "Lan is also looking at ABC-1 flaky retries", t0() + secs(700));
    let other = add(&kb, "Lunch was good", t0() + secs(701));
    let l = load(&kb);
    let b = ask::retrieve(
        &l.idx,
        &l.st,
        &l.reg,
        &plan(&["ABC-1"], &["item"], Mode::Current),
        &[waiting.clone(), other],
        30_000,
    );
    let un: Vec<_> = b.items.iter().filter(|i| i.kind == "unfiled").collect();
    assert_eq!(un.len(), 1, "{:?}", b.items);
    assert_eq!(un[0].id, waiting.id.as_str());
    assert!(!un[0].confirmed);
    assert!(un[0].text.contains("flaky retries"));
}

#[test]
fn retrieve_respects_budget() {
    let (_d, kb) = setup();
    let note = NoteId::new("n_20261201000000_aaaaaaaaaaaaa");
    let batch = BatchId::new("b_bulk");
    let at = t0();
    let records: Vec<Record> = (0..5000)
        .map(|i| {
            Record::Fact(Fact {
                id: new_fact_id(),
                note: note.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Comment,
                    item: pith_core::ids::EntityId::new(format!("item/i-{:04}", i % 2500)),
                    to: None,
                    to_status: None,
                    due: None,
                    project: None,
                    text: Some(format!("progress comment number {i} on the long running task")),
                },
                when: Some(When::Day(d("2026-12-01") + chrono::Duration::days((i % 10) as i64))),
                when_text: None,
                quote: format!("quote text for the comment number {i} in the original note"),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "test".into(),
                at,
            })
        })
        .collect();
    let line = FiledLine { note: note.clone(), batch: batch.clone(), outcome: Outcome::Filed, at };
    store::append_batch(&kb, &batch, &records, &[], &[line], at).unwrap();
    filer::rebuild(&kb).unwrap();
    let l = load(&kb);
    let b = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&[], &["item"], Mode::History), &[], 30_000);
    let size = serde_json::to_string(&b).unwrap().chars().count() / 3;
    assert!(size <= 30_000, "{size}");
    assert!(!b.items.is_empty());
    assert!(b.truncated.is_some());
    // A small budget still holds, and what is kept is the newest.
    let tiny = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&[], &["item"], Mode::History), &[], 2_000);
    assert!(serde_json::to_string(&tiny).unwrap().chars().count() / 3 <= 2_000);
    assert!(tiny.truncated.is_some());
}

#[test]
fn plan_resolves_untrusted_output_leniently() {
    let (_d, kb) = filed_kb();
    let l = load(&kb);
    let raw = json!({"entities": ["ABC-1", 7], "types": ["item", "bogus", "metric"], "mode": "weird",
                     "from": "2026-12-01", "to": "not a date", "terms": ["x"], "extra": 1});
    let p = QueryPlan::from_value(&raw).unwrap();
    assert_eq!(p.types, vec!["item", "metric"]);
    assert_eq!(p.mode, Mode::Current);
    assert_eq!(p.from, Some(d("2026-12-01")));
    assert_eq!(p.to, None);
    assert_eq!(p.entities, vec!["ABC-1"]);
    assert!(QueryPlan::from_value(&json!("nope")).is_err());
    // A plan with an unknown name retrieves nothing from state, and does not fail.
    let b = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&["ZZZ-9"], &["item"], Mode::Current), &[], 30_000);
    assert!(b.items.is_empty());
}

struct Canned(Value);
impl Model for Canned {
    fn complete_json(&self, _: &JsonRequest) -> Result<Value, ModelError> {
        Ok(self.0.clone())
    }
    fn label(&self) -> String {
        "canned".into()
    }
}

#[test]
fn malformed_answer_is_an_error() {
    let b = bundle(vec![]);
    assert!(ask::answer(&Canned(json!({"claims": "no"})), "q?", &b).is_err());
    assert!(ask::answer(&Canned(json!([1, 2])), "q?", &b).is_err());
    let ok = ask::answer(
        &Canned(json!({"summary": "s", "claims": [{"text": "t", "cites": ["f_1"], "surprise": true}]})),
        "q?",
        &b,
    )
    .unwrap();
    assert_eq!(ok.claims.len(), 1);
}

#[test]
fn ask_end_to_end_replay() {
    let (dir, kb) = filed_kb();
    let rec = dir.path().join("ask-rec");
    let question = "What is each team member working on right now?";
    let now = t0() + secs(900);
    let today = now.date_naive();
    let l = load(&kb);

    let mut plan_req = ask::plan_request(question, &l.reg, today);
    plan_req.system.push_str(
        "\nFor historical questions, known_at is the latest recorded time the owner wants to consider (RFC3339 or a local YYYY-MM-DD day). effective_on is the YYYY-MM-DD day to evaluate the effective history. Omit each unless asked. Use history for event sequences and current for the state as of a day.",
    );
    plan_req.schema["properties"]["known_at"] = json!({"type": "string"});
    plan_req.schema["properties"]["effective_on"] = json!({"type": "string", "format": "date"});
    record(
        &rec,
        &plan_req,
        json!({"entities": [], "types": ["item"], "mode": "current", "terms": []}),
    );
    let planned = plan(&[], &["item"], Mode::Current);
    let memory = pith_core::memory::Memory::load(&kb).unwrap();
    let b = memory
        .retrieve_on(&kb, &l.idx, &planned, Config::default().bundle_budget_tokens)
        .unwrap();
    record(
        &rec,
        &ask::answer_request(question, &b),
        json!({
            "summary": "Alex and Lan each have one item.",
            "claims": [
                {"text": "Alex is working on ABC-1", "cites": ["row:item/abc-1"]},
                {"text": "Lan is working on DEF-2", "cites": ["row:item/def-2"]},
                {"text": "Minh is working on 3 reviews", "cites": []}
            ],
            "suggested_view": "state/items",
            "data": {}
        }),
    );

    let (ans, used) = ask::ask(&kb, &Replay::from_dir(&rec), &Config::default(), question, now).unwrap();
    assert!(used.items.iter().any(|item| item.id == "row:item/abc-1"), "{:?}", used.items);
    assert!(used.items.iter().any(|item| item.id == "row:item/def-2"), "{:?}", used.items);
    assert!(ans.claims[0].cites.iter().all(|c| c.starts_with("row:")));
    assert_eq!(ans.claims[0].flag, Some(Flag::Unconfirmed));
    assert_eq!(ans.claims[2].flag, Some(Flag::Unsupported));
    let out = ask::render(&ans, &used);
    assert!(out.starts_with("Alex and Lan each have one item. [unconfirmed]\n"), "{out}");
    assert!(out.contains("Alex is working on ABC-1 [unconfirmed]"), "{out}");
    assert!(out.contains("row:item/abc-1"), "{out}");
    assert!(out.contains("[unsupported — no source]"), "{out}");
    // Pin the id type used by tests above.
    let _ = FactId::new("f_x");
}

fn summarised(summary: &str, claims: Vec<(&str, Vec<&str>)>, b: &Bundle) -> Answer {
    let mut a = answer(claims);
    a.summary = summary.into();
    ask::verify(a, b)
}

#[test]
fn summary_is_verified_and_labelled() {
    let b = bundle(vec![item("f_1", "metric latency 40", Some("latency is down 40%"), Some("2026-12-02"), true)]);
    let bad = summarised("Latency fell by 7 points", vec![("latency 40%", vec!["f_1"])], &b);
    assert_eq!(bad.summary_flag, Some(Flag::Unsupported));
    assert!(ask::render(&bad, &b).starts_with("Latency fell by 7 points [unverified summary]\n"));
    let bad_date = summarised("Latency changed on 2026-12-09", vec![("latency 40%", vec!["f_1"])], &b);
    assert_eq!(bad_date.summary_flag, Some(Flag::Unsupported));

    let clean = summarised("Latency is down 40% since 2026-12-02", vec![("latency 40%", vec!["f_1"])], &b);
    assert_eq!(clean.summary_flag, None);
    assert!(ask::render(&clean, &b).starts_with("Latency is down 40% since 2026-12-02\n"));

    let b2 = bundle(vec![item("f_2", "x", Some("x"), None, false)]);
    let unconf = summarised("Something happened", vec![("x", vec!["f_2"])], &b2);
    assert_eq!(unconf.summary_flag, Some(Flag::Unconfirmed));
    assert!(ask::render(&unconf, &b2).starts_with("Something happened [unconfirmed]\n"));
    let json = serde_json::to_value(&bad).unwrap();
    assert_eq!(json["summary_flag"], "unsupported");
    // A model-sent summary_flag is ignored.
    let parsed: Answer = serde_json::from_value(json!({"summary": "s", "summary_flag": "bogus", "claims": []})).unwrap();
    assert_eq!(parsed.summary_flag, None);
}

#[test]
fn render_shows_partial_when_truncated() {
    let mut b = bundle(vec![]);
    let a = ask::verify(answer(vec![]), &b);
    assert!(!ask::render(&a, &b).contains("Partial"));
    b.truncated = Some("Over the size budget: 3 of the oldest items were left out.".into());
    let out = ask::render(&a, &b);
    assert!(out.contains("Partial: Over the size budget: 3 of the oldest items were left out."), "{out}");
    assert!(include_str!("../prompts/answer.md").contains("partial"));
}

#[test]
fn ask_reports_corruption_and_recovers_a_missing_index() {
    let (_dir, kb) = setup();
    let note = add(&kb, "Alex asked about staging", t0());
    let ask = || ask::ask(&kb, &Scripted, &Config::default(), "what about Alex?", t0());
    let index = kb.pith_dir().join("index.sqlite");
    std::fs::write(&index, b"this is not a database, not even close, padding padding padding padding").unwrap();
    let err = ask().err().expect("corrupt database");
    assert!(err.downcast_ref::<rusqlite::Error>().is_some(), "{err:#}");
    std::fs::remove_file(&index).unwrap();
    let (_, bundle) = ask().unwrap();
    assert!(bundle.items.iter().any(|i| i.id == note.id.as_str()));
    assert_eq!(Index::open(&kb).unwrap().search("Alex", 1).unwrap().len(), 1);
}

#[test]
fn try_retrieve_propagates_index_errors() {
    let (_d, kb) = filed_kb();
    let l = load(&kb);
    let index = kb.pith_dir().join("index.sqlite");
    // Replace the file under the open handle's path with garbage and reopen.
    std::fs::write(&index, b"garbage garbage garbage garbage garbage garbage garbage garbage garbage").unwrap();
    let bad = Index::open(&kb).unwrap();
    let p = plan(&["DEF-2"], &["item"], Mode::History);
    assert!(ask::try_retrieve(&bad, &l.st, &l.reg, &p, &[], 30_000).is_err());
    let mut s = plan(&[], &[], Mode::Search);
    s.terms = vec!["export".into()];
    assert!(ask::try_retrieve(&bad, &l.st, &l.reg, &s, &[], 30_000).is_err());
}

#[test]
fn current_mode_falls_back_to_history_for_shipped_and_filters_metrics() {
    let (dir, kb) = setup();
    let notes = vec![
        add(&kb, "Lan shipped the checkout page; latency is 40% lower", t0()),
    ];
    let reply = json!({"notes":[
        {"note": notes[0].id, "no_facts": false, "corrections": [], "facts": [
            {"type":"shipped","what":"checkout page","quote":"shipped the checkout page"},
            {"type":"metric","name":"latency","value":40,"unit":"%","quote":"latency is 40% lower"}]}
    ]});
    let report = file(&kb, &dir.path().join("rec"), &notes, reply, t0() + secs(600));
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let l = load(&kb);
    let b = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&[], &["shipped"], Mode::Current), &[], 30_000);
    assert_eq!(b.items.len(), 1, "{:?}", b.items);
    assert_eq!(b.items[0].kind, "fact");
    assert!(b.items[0].text.contains("checkout page"));

    let all = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&[], &["metric"], Mode::Current), &[], 30_000);
    assert_eq!(all.items.len(), 1, "{:?}", all.items);
    let named = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&["latency"], &["metric"], Mode::Current), &[], 30_000);
    assert_eq!(named.items.len(), 1);
    let other = ask::retrieve(&l.idx, &l.st, &l.reg, &plan(&["Lan"], &["metric"], Mode::Current), &[], 30_000);
    assert!(other.items.is_empty(), "{:?}", other.items);
}

// ---- final review item 13: history reads facts from fresh state ----

#[test]
fn history_skips_a_fact_retracted_after_the_index_was_built() {
    let (_d, kb) = filed_kb();
    let k = store::load(&kb).unwrap();
    let target = k
        .records
        .iter()
        .find_map(|r| match r {
            Record::Fact(f) if matches!(&f.body, FactBody::Item { op: ItemOp::Assign, .. }) => Some(f.id.clone()),
            _ => None,
        })
        .unwrap();
    let p = plan(&[], &["item"], Mode::History);
    let l = load(&kb);
    let before = ask::try_retrieve(&l.idx, &l.st, &l.reg, &p, &[], 30_000).unwrap();
    assert!(before.items.iter().any(|i| i.id == target.as_str()), "{:?}", before.items);
    // An owner retract lands, but nothing rebuilds the index yet.
    let c = Record::Correction(Correction {
        id: new_fact_id(),
        batch: BatchId::new("b_owner"),
        op: CorrectionOp::Retract { fact: target.clone() },
        source: CorrectionSource::Owner,
        status: Status::Confirmed,
        resolves: None,
        at: t0() + secs(900),
    });
    store::append_batch(&kb, &BatchId::new("b_owner"), &[c], &[], &[], t0() + secs(900)).unwrap();
    let notes = inbox::read_all(&kb).unwrap();
    let k = store::load(&kb).unwrap();
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let after = ask::try_retrieve(&l.idx, &st, &reg, &p, &[], 30_000).unwrap();
    assert!(after.items.iter().all(|i| i.id != target.as_str()), "{:?}", after.items);
}

// ---- final review item 15: failed and backed-off notes are still asked about ----

struct Scripted;
impl Model for Scripted {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        if req.schema.to_string().contains("\"claims\"") {
            Ok(json!({"summary": "none", "claims": [], "suggested_view": "", "data": null}))
        } else {
            Ok(json!({"entities": ["Alex"], "types": [], "mode": "search", "terms": ["Alex"]}))
        }
    }
    fn label(&self) -> String {
        "scripted".into()
    }
}

#[test]
fn note_in_its_backoff_window_still_reaches_the_bundle() {
    let (_d, kb) = setup();
    let n = add(&kb, "Alex asked about the staging access", t0());
    let line = FiledLine {
        note: n.id.clone(),
        batch: BatchId::new("b_fail"),
        outcome: Outcome::Failed { reason: "boom".into(), attempts: 1 },
        at: t0(),
    };
    store::append_batch(&kb, &BatchId::new("b_fail"), &[], &[], &[line], t0()).unwrap();
    filer::rebuild(&kb).unwrap();
    // 10 s later the note is inside its 60 s back-off.
    let (_ans, bundle) = ask::ask(&kb, &Scripted, &Config::default(), "what about Alex?", t0() + secs(10)).unwrap();
    assert!(bundle.items.iter().any(|i| i.kind == "unfiled" && i.id == n.id.as_str()), "{:?}", bundle.items);
}

#[test]
fn ask_replans_once_and_releases_locks_for_inference() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Changing<'a> {
        kb: &'a Kb,
        changes: usize,
        plans: AtomicUsize,
    }
    impl Model for Changing<'_> {
        fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
            let lease = std::fs::File::create(self.kb.pith_dir().join("write.lock")).unwrap();
            fs4::FileExt::try_lock(&lease).unwrap();
            fs4::FileExt::unlock(&lease).unwrap();
            let db = rusqlite::Connection::open(self.kb.pith_dir().join("index.sqlite")).unwrap();
            db.execute_batch("PRAGMA busy_timeout=0; BEGIN EXCLUSIVE; ROLLBACK").unwrap();
            if !req.schema.to_string().contains("\"claims\"") {
                let n = self.plans.fetch_add(1, Ordering::SeqCst);
                if n < self.changes {
                    add(self.kb, "Alex asked about staging", t0() + secs(n as i64));
                }
            }
            Scripted.complete_json(req)
        }
        fn label(&self) -> String {
            "changing".into()
        }
    }

    for changes in [1, 2] {
        let (_d, kb) = setup();
        drop(pith_core::memory::consistent(&kb).unwrap());
        let model = Changing { kb: &kb, changes, plans: AtomicUsize::new(0) };
        let result = ask::ask(&kb, &model, &Config::default(), "what about Alex?", t0());
        assert_eq!(model.plans.load(Ordering::SeqCst), 2);
        if changes == 1 {
            assert!(result.unwrap().1.items.iter().any(|i| i.kind == "unfiled"));
        } else {
            assert!(result.err().unwrap().to_string().contains("memory changed during planning"));
        }
    }
}

#[test]
fn verify_fresh_rejects_inactive_out_of_scope_and_undelivered_citations() {
    let (_dir, kb) = filed_kb();
    let memory = pith_core::memory::Memory::load(&kb).unwrap();
    let planned = pith_core::investigation::snapshot_revision(&memory);
    let fact = memory
        .k
        .records
        .iter()
        .find_map(|r| match r {
            Record::Fact(f)
                if matches!(
                    &f.body,
                    FactBody::Item {
                        op: ItemOp::Assign,
                        ..
                    }
                ) =>
            {
                Some(f.clone())
            }
            _ => None,
        })
        .unwrap();
    let delivered = bundle(vec![item(
        fact.id.as_str(),
        "Alex owns ABC-1",
        Some("Alex is fixing"),
        None,
        true,
    )]);
    let cited = answer(vec![("Alex owns it", vec![fact.id.as_str()])]);
    let (ok, _) = ask::verify_fresh(cited.clone(), delivered.clone(), &memory, &planned, None);
    assert_eq!(ok.claims[0].flag, None);

    let missing = answer(vec![("Alex owns it", vec!["f_not_delivered"])]);
    let (bad, partial) = ask::verify_fresh(missing, delivered.clone(), &memory, &planned, None);
    assert_eq!(bad.claims[0].flag, Some(Flag::Unsupported));
    assert!(partial.truncated.is_some());

    let retract = Record::Correction(Correction {
        id: new_fact_id(),
        batch: BatchId::new("b_retract"),
        op: CorrectionOp::Retract {
            fact: fact.id.clone(),
        },
        source: CorrectionSource::Owner,
        status: Status::Confirmed,
        resolves: None,
        at: t0() + secs(900),
    });
    store::append_batch(
        &kb,
        &BatchId::new("b_retract"),
        &[retract],
        &[],
        &[],
        t0() + secs(900),
    )
    .unwrap();
    let after = pith_core::memory::Memory::load(&kb).unwrap();
    let (stale, bundle) = ask::verify_fresh(cited, delivered, &after, &planned, None);
    assert_eq!(stale.claims[0].flag, Some(Flag::Unsupported));
    assert!(stale.summary_flag.is_some());
    assert!(bundle.truncated.is_some());
}

#[test]
fn ask_marks_partial_when_a_cited_fact_is_retracted_during_answering() {
    let (_dir, kb) = filed_kb();
    let k = store::load(&kb).unwrap();
    let fact = k
        .records
        .iter()
        .find_map(|r| match r {
            Record::Fact(f)
                if matches!(
                    &f.body,
                    FactBody::Item {
                        op: ItemOp::Create,
                        ..
                    }
                ) =>
            {
                Some(f.id.clone())
            }
            _ => None,
        })
        .unwrap();
    struct RetractCite<'a> {
        kb: &'a Kb,
        fact: FactId,
    }
    impl Model for RetractCite<'_> {
        fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
            if req.schema.to_string().contains("\"claims\"") {
                let c = Record::Correction(Correction {
                    id: new_fact_id(),
                    batch: BatchId::new("b_live"),
                    op: CorrectionOp::Retract {
                        fact: self.fact.clone(),
                    },
                    source: CorrectionSource::Owner,
                    status: Status::Confirmed,
                    resolves: None,
                    at: t0() + secs(20),
                });
                store::append_batch(
                    self.kb,
                    &BatchId::new("b_live"),
                    &[c],
                    &[],
                    &[],
                    t0() + secs(20),
                )
                .unwrap();
                return Ok(json!({
                    "summary": "ABC-1 is open",
                    "claims": [{"text": "ABC-1 is open", "cites": [self.fact.as_str()]}],
                    "suggested_view": "",
                    "data": {}
                }));
            }
            Ok(json!({"entities": ["ABC-1"], "types": ["item"], "mode": "history", "terms": []}))
        }
        fn label(&self) -> String {
            "retract-cite".into()
        }
    }
    let (ans, bundle) = ask::ask(
        &kb,
        &RetractCite { kb: &kb, fact },
        &Config::default(),
        "ABC-1?",
        t0() + secs(30),
    )
    .unwrap();
    assert!(
        ans.claims.iter().any(|c| c.flag == Some(Flag::Unsupported))
            || ans.summary_flag.is_some()
            || bundle.truncated.is_some(),
        "{ans:?} {bundle:?}"
    );
}

#[test]
fn out_of_scope_citation_is_rejected() {
    let (_dir, kb) = setup();
    std::fs::write(kb.root.join("facts/FORMAT"), "2\n").unwrap();
    let harbor_note = add(&kb, "Harbor payment retry is blocked", t0());
    let meadow_note = add(&kb, "Meadow cards shipped", t0() + secs(1));
    let harbor = pith_core::ids::EntityId::new("project/harbor");
    let meadow = pith_core::ids::EntityId::new("project/meadow");
    let harbor_item =
        pith_core::entities::entity_id(pith_core::entities::EntityKind::Item, "Payment retry");
    let meadow_item =
        pith_core::entities::entity_id(pith_core::entities::EntityKind::Item, "Meadow cards");
    let harbor_fact = pith_core::ids::new_fact_id();
    let meadow_fact = pith_core::ids::new_fact_id();
    let batch = pith_core::ids::new_batch_id();
    store::append_batch(
        &kb,
        &batch,
        &[
            Record::Fact(Fact {
                id: harbor_fact.clone(),
                note: harbor_note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Create,
                    item: harbor_item,
                    project: Some(harbor.clone()),
                    to_status: Some(ItemStatus::Open),
                    to: None,
                    due: None,
                    text: Some("blocked".into()),
                },
                when: None,
                when_text: None,
                quote: "Harbor payment retry is blocked".into(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "model".into(),
                at: t0(),
            }),
            Record::Fact(Fact {
                id: meadow_fact.clone(),
                note: meadow_note.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Create,
                    item: meadow_item,
                    project: Some(meadow.clone()),
                    to_status: Some(ItemStatus::Open),
                    to: None,
                    due: None,
                    text: Some("shipped".into()),
                },
                when: None,
                when_text: None,
                quote: "Meadow cards shipped".into(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "model".into(),
                at: t0(),
            }),
        ],
        &[
            pith_core::entities::EntityRecord {
                batch: batch.clone(),
                op: pith_core::entities::EntityOp::Create {
                    id: harbor,
                    kind: pith_core::entities::EntityKind::Project,
                    name: "Harbor".into(),
                },
                status: Status::Confirmed,
                at: t0(),
            },
            pith_core::entities::EntityRecord {
                batch: batch.clone(),
                op: pith_core::entities::EntityOp::Create {
                    id: meadow,
                    kind: pith_core::entities::EntityKind::Project,
                    name: "Meadow".into(),
                },
                status: Status::Confirmed,
                at: t0(),
            },
        ],
        &[
            FiledLine {
                note: harbor_note.id,
                batch: batch.clone(),
                outcome: Outcome::Filed,
                at: t0(),
            },
            FiledLine {
                note: meadow_note.id,
                batch: batch.clone(),
                outcome: Outcome::Filed,
                at: t0(),
            },
        ],
        t0(),
    )
    .unwrap();
    filer::rebuild(&kb).unwrap();
    let memory = pith_core::memory::Memory::load(&kb).unwrap();
    let planned = pith_core::investigation::snapshot_revision(&memory);
    let delivered = bundle(vec![
        item(
            harbor_fact.as_str(),
            "Harbor blocked",
            Some("Harbor payment retry is blocked"),
            None,
            true,
        ),
        item(
            meadow_fact.as_str(),
            "Meadow shipped",
            Some("Meadow cards shipped"),
            None,
            true,
        ),
    ]);
    let cited = answer(vec![("Meadow shipped", vec![meadow_fact.as_str()])]);
    let (ans, partial) =
        ask::verify_fresh(cited, delivered, &memory, &planned, Some("project/harbor"));
    assert_eq!(ans.claims[0].flag, Some(Flag::Unsupported));
    assert!(partial.truncated.is_some());
}
