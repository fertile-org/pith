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
}
