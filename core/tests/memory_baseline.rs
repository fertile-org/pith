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
