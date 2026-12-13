use pith_core::eval;
use pith_core::ids;
use pith_core::llm::replay::Replay;
use std::path::PathBuf;

fn public() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/public")
}

#[test]
fn seeded_ids_repeat_and_unseeded_ids_do_not() {
    let at = chrono::NaiveDate::from_ymd_opt(2026, 12, 8).unwrap().and_hms_opt(1, 2, 3).unwrap();
    let a = ids::with_seed(7, || (ids::new_note_id(at), ids::new_fact_id(), ids::new_batch_id()));
    let b = ids::with_seed(7, || (ids::new_note_id(at), ids::new_fact_id(), ids::new_batch_id()));
    let c = ids::with_seed(8, || (ids::new_note_id(at), ids::new_fact_id(), ids::new_batch_id()));
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_ne!(ids::new_fact_id(), ids::new_fact_id());
}

#[test]
fn eval_offline_meets_bar() {
    let dir = public();
    let cases = eval::case_dirs(&dir).unwrap();
    assert!(cases.len() >= 8, "need at least 8 public cases, found {}", cases.len());
    // Each case replays from its own replay/ folder.
    let report = eval::run_with(
        &|case: &std::path::Path| -> Box<dyn pith_core::llm::Model> { Box::new(Replay::from_dir(&case.join("replay"))) },
        &dir,
        "Minh",
    )
    .unwrap();
    println!("{report}");
    assert!(report.cases >= 8);
    let errors: Vec<_> = report.failures.iter().filter(|f| f.starts_with("error:")).collect();
    assert!(errors.is_empty(), "{errors:#?}");
    assert!(report.total_claims > 0, "no answers were produced");
    assert_eq!(report.unsupported_claims, 0, "{:#?}", report.failures);
    assert!(report.fact_precision >= 0.95, "{:#?}", report.failures);
    assert!(report.passed(), "{report}");
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

#[test]
fn a_forbidden_claim_in_a_replayed_answer_fails_the_run() {
    let tmp = tempfile::tempdir().unwrap();
    let case = tmp.path().join("english_todo");
    copy_dir(&public().join("english_todo"), &case);
    let q = std::fs::read_to_string(case.join("questions.jsonl")).unwrap();
    std::fs::write(case.join("questions.jsonl"), q.replacen("\"must_not_claim\":[]", "\"must_not_claim\":[\"no owner assigned\"]", 1)).unwrap();
    let report = eval::run_with(
        &|c: &std::path::Path| -> Box<dyn pith_core::llm::Model> { Box::new(Replay::from_dir(&c.join("replay"))) },
        tmp.path(),
        "Minh",
    )
    .unwrap();
    assert!(report.wrong_claims >= 1, "{report}");
    assert!(!report.passed(), "{report}");
}
