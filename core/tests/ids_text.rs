use chrono::NaiveDate;
use pith_core::ids::new_note_id;
use pith_core::text::{nfc, quote_in};
use regex::Regex;

#[test]
fn note_id_shape_and_uniqueness() {
    let at = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap().and_hms_opt(14, 32, 5).unwrap();
    let a = new_note_id(at);
    let b = new_note_id(at);
    assert!(Regex::new(r"^n_20261212143205_[a-z2-7]{13}$").unwrap().is_match(a.as_str()));
    assert_ne!(a, b);
}

#[test]
fn fact_and_batch_id_shape() {
    let re_f = Regex::new(r"^f_[a-z2-7]{13}$").unwrap();
    let re_b = Regex::new(r"^b_[a-z2-7]{13}$").unwrap();
    assert!(re_f.is_match(pith_core::ids::new_fact_id().as_str()));
    assert!(re_b.is_match(pith_core::ids::new_batch_id().as_str()));
}

#[test]
fn quote_check_folds_case_and_space_but_keeps_diacritics() {
    let note = "@Lộc fix issue   hiển thị\nmàn hình lỗi";
    assert!(quote_in(note, "lộc FIX issue hiển thị màn hình"));
    assert!(!quote_in(note, "Lọc fix issue"));
    assert!(!quote_in(note, "Loc fix issue"));
    assert!(!quote_in(note, ""));
}

#[test]
fn nfc_composes() {
    assert_eq!(nfc("Lo\u{0323}\u{0302}c"), "Lộc");
}
