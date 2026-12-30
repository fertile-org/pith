mod common;
use common::*;
use pith_core::{config::Config, entities::Registry, inbox, memory::Memory, state, store};

#[test]
fn snapshot_matches_replay() {
    let (_dir, kb) = setup();
    let n = add(&kb, "Harbor voucher", t0());
    let m = Memory::load(&kb).unwrap();
    let notes = inbox::read_all(&kb).unwrap();
    let k = store::load(&kb).unwrap();
    assert_eq!(
        m.st,
        state::compute(&k, &notes, &Registry::from_knowledge(&k))
    );
    assert_eq!(m.waiting(), vec![n.clone()]);
    let payload = |c: &pith_core::extract::BatchContext| pith_core::extract::request(c).user;
    assert_eq!(
        payload(&m.filing(&[n], &Config::default())),
        payload(&ctx(&kb, &notes))
    );
}

#[test]
fn cross_device_waiting_is_visible_to_ask() {
    use pith_core::{
        ask::{Mode, QueryPlan},
        filer,
        index::{self, Index},
    };
    let (_dir, kb) = setup();
    let mut n = add(&kb, "remote voucher", t0());
    n.device = "remote".into();
    let m = Memory::from_parts(vec![n.clone()], Default::default());
    assert!(filer::pending(&kb, &m.k, &m.notes).is_empty());
    index::rebuild(&kb, &m.k, &m.notes, &m.st).unwrap();
    let p = QueryPlan {
        mode: Mode::Search,
        terms: vec!["voucher".into()],
        entities: vec![],
        types: vec![],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
    };
    let b = m.retrieve(&Index::open(&kb).unwrap(), &p, 6000).unwrap();
    assert!(b
        .items
        .iter()
        .any(|i| i.kind == "unfiled" && i.id == n.id.as_str()));
}

#[test]
fn bridge_parity() {
    let (_d, kb) = setup();
    add(&kb, "A pending note", t0());
    let m = Memory::load(&kb).unwrap();
    let (notes, k, reg, st) = pith_core::library::load_world(&kb).unwrap();
    assert_eq!((&notes, &k, &st), (&m.notes, &m.k, &m.st));
    assert_eq!(
        pith_core::questions::derive(&k, &reg, &st),
        pith_core::questions::derive(&m.k, &m.reg, &m.st)
    );
}

#[test]
fn stale_index_is_rejected() {
    use pith_core::{filer, index::Index};
    let (_d, kb) = setup();
    filer::rebuild(&kb).unwrap();
    let prior = Memory::load(&kb).unwrap();
    let pinned = Index::checked(&kb, &prior.k, &prior.notes).unwrap();
    add(&kb, "new evidence", t0());
    let next = Memory::load(&kb).unwrap();
    assert!(Index::checked(&kb, &next.k, &next.notes).is_err());
    assert!(pinned.search("evidence", 5).unwrap().is_empty());
    drop(pinned);
    let (current, idx) = pith_core::memory::consistent(&kb).unwrap();
    assert_eq!(current.notes, next.notes);
    assert_eq!(idx.search("evidence", 5).unwrap().len(), 1);
    drop(idx);
    filer::rebuild(&kb).unwrap();
    assert!(Index::checked(&kb, &next.k, &next.notes).is_ok());
}

#[test]
fn stale_reader_retries_while_writer_is_busy_but_current_reader_succeeds() {
    use pith_core::{filer, library::search_notes};
    let (_d, kb) = setup();
    add(&kb, "old evidence", t0());
    filer::rebuild(&kb).unwrap();
    let lease = std::fs::File::create(kb.pith_dir().join("write.lock")).unwrap();
    fs4::FileExt::lock(&lease).unwrap();
    assert_eq!(search_notes(&kb, "evidence", 5).unwrap().len(), 1);
    add(&kb, "new evidence", t0() + secs(1));
    let err = search_notes(&kb, "evidence", 5).unwrap_err();
    assert!(err.to_string().contains("busy, retry"), "{err:#}");
    fs4::FileExt::unlock(&lease).unwrap();
    assert_eq!(search_notes(&kb, "evidence", 5).unwrap().len(), 2);
}

#[test]
fn first_search_repairs_after_interrupted_transaction() {
    use pith_core::{filer, library::search_notes};
    let (_d, kb) = setup();
    filer::rebuild(&kb).unwrap();
    add(&kb, "new evidence", t0());
    let db = rusqlite::Connection::open(kb.pith_dir().join("index.sqlite")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE; DELETE FROM checkpoint")
        .unwrap();
    drop(db); // Connection closes without committing.
    assert_eq!(search_notes(&kb, "evidence", 5).unwrap().len(), 1);
}

#[test]
fn failed_refresh_preserves_sql_error_and_rebuild_hint() {
    let (_d, kb) = setup();
    drop(pith_core::memory::consistent(&kb).unwrap());
    add(&kb, "new evidence", t0());
    let db = rusqlite::Connection::open(kb.pith_dir().join("index.sqlite")).unwrap();
    db.execute_batch("DROP TABLE manifest").unwrap();
    let err = pith_core::library::search_notes(&kb, "evidence", 5).unwrap_err();
    assert!(err.to_string().contains("pith rebuild"), "{err:#}");
    let cause = err.downcast_ref::<rusqlite::Error>().unwrap();
    assert!(cause.to_string().contains("manifest"), "{err:#}");
}

#[test]
fn shared_snapshot_preserves_changed_offset_at_same_instant() {
    let (_dir, kb) = setup();
    add(&kb, "midnight", t0());
    let before = Memory::shared(&kb).unwrap();
    let file = kb.inbox_dir().join("2026-12-12.md");
    let contents = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, contents.replace("10:00:00+07:00", "22:00:00-05:00")).unwrap();
    std::fs::rename(file, kb.inbox_dir().join("2026-12-11.md")).unwrap();

    let after = Memory::shared(&kb).unwrap();
    assert_eq!(before.notes[0].captured_at, after.notes[0].captured_at);
    assert_eq!(before.notes[0].captured_at.date_naive(), t0().date_naive());
    assert_eq!(
        after.notes[0].captured_at.date_naive(),
        t0().date_naive().pred_opt().unwrap()
    );
}

fn inbox_file(kb: &pith_core::kb::Kb) -> std::path::PathBuf {
    kb.inbox_dir().join("2026-12-12.md")
}

#[test]
fn same_size_rewrite_falls_back_to_full_source_check() {
    use pith_core::{filer, index::Index, memory};
    let (_dir, kb) = setup();
    add(&kb, "aaaa", t0());
    filer::rebuild(&kb).unwrap();
    let (before, _) = memory::consistent(&kb).unwrap();
    let file = inbox_file(&kb);
    let contents = std::fs::read_to_string(&file).unwrap();
    assert!(contents.contains("aaaa"));
    std::fs::write(&file, contents.replace("aaaa", "bbbb")).unwrap();
    assert_eq!(
        std::fs::metadata(&file).unwrap().len() as usize,
        contents.len()
    );
    let after = Memory::shared(&kb).unwrap();
    assert_eq!(after.notes[0].text, "bbbb");
    assert!(Index::checked(&kb, &after.k, &after.notes).is_err());
    let (current, idx) = memory::consistent(&kb).unwrap();
    assert_eq!(current.notes[0].text, "bbbb");
    assert_eq!(
        idx.note_text(current.notes[0].id.as_str())
            .unwrap()
            .as_deref(),
        Some("bbbb")
    );
    assert!(Index::checked(&kb, &before.k, &before.notes).is_err());
}

#[test]
fn offset_change_falls_back_to_full_source_check() {
    use pith_core::{filer, index::Index, memory};
    let (_dir, kb) = setup();
    add(&kb, "midnight", t0());
    filer::rebuild(&kb).unwrap();
    let (before, _) = memory::consistent(&kb).unwrap();
    let file = inbox_file(&kb);
    let contents = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, contents.replace("10:00:00+07:00", "22:00:00-05:00")).unwrap();
    std::fs::rename(&file, kb.inbox_dir().join("2026-12-11.md")).unwrap();
    let after = Memory::shared(&kb).unwrap();
    assert_eq!(before.notes[0].captured_at, after.notes[0].captured_at);
    assert_ne!(
        before.notes[0].captured_at.offset(),
        after.notes[0].captured_at.offset()
    );
    assert!(Index::checked(&kb, &after.k, &after.notes).is_err());
    let (current, idx) = memory::consistent(&kb).unwrap();
    assert_eq!(
        current.notes[0].captured_at.offset(),
        after.notes[0].captured_at.offset()
    );
    assert_eq!(
        idx.note_text(current.notes[0].id.as_str())
            .unwrap()
            .as_deref(),
        Some("midnight")
    );
    assert!(Index::checked(&kb, &before.k, &before.notes).is_err());
}

#[test]
fn tail_repair_falls_back_to_full_source_check() {
    use pith_core::{filer, index::Index, memory};
    let (_dir, kb) = setup();
    let first = add(&kb, "whole", t0());
    filer::rebuild(&kb).unwrap();
    let (before, _) = memory::consistent(&kb).unwrap();
    let file = inbox_file(&kb);
    let mut torn = std::fs::read_to_string(&file).unwrap();
    torn.push_str("## 10:01:00+07:00 · n_20261212100100_abcdefghijklm\nhalf writt");
    std::fs::write(&file, &torn).unwrap();
    let skipped = Memory::shared(&kb).unwrap();
    assert_eq!(skipped.notes.len(), 1);
    assert_eq!(skipped.notes[0].text, "whole");
    let repaired = format!(
        "{}## 10:01:00+07:00 · n_20261212100100_abcdefghijklm\nrepaired\n\n",
        std::fs::read_to_string(&file)
            .unwrap()
            .split("## 10:01:00+07:00")
            .next()
            .unwrap()
    );
    std::fs::write(&file, repaired).unwrap();
    let after = Memory::shared(&kb).unwrap();
    assert_eq!(after.notes.len(), 2);
    assert_eq!(after.notes[1].text, "repaired");
    assert!(Index::checked(&kb, &after.k, &after.notes).is_err());
    let (current, idx) = memory::consistent(&kb).unwrap();
    assert_eq!(current.notes.len(), 2);
    assert_eq!(
        idx.note_text(current.notes[1].id.as_str())
            .unwrap()
            .as_deref(),
        Some("repaired")
    );
    assert_eq!(current.notes[0].id, first.id);
    assert!(Index::checked(&kb, &before.k, &before.notes).is_err());
}

#[test]
fn git_replacement_falls_back_to_full_source_check() {
    use pith_core::{filer, git, index::Index, memory};
    let (_dir, kb) = setup();
    add(&kb, "committed text", t0());
    filer::rebuild(&kb).unwrap();
    git::commit(&kb.root, "seed").unwrap();
    let (before, _) = memory::consistent(&kb).unwrap();
    let file = inbox_file(&kb);
    let contents = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, contents.replace("committed text", "replaced text!")).unwrap();
    filer::rebuild(&kb).unwrap();
    let (changed, _) = memory::consistent(&kb).unwrap();
    assert_eq!(changed.notes[0].text, "replaced text!");
    let status = std::process::Command::new("git")
        .args(["checkout", "--", "inbox"])
        .current_dir(&kb.root)
        .status()
        .unwrap();
    assert!(status.success());
    let after = Memory::shared(&kb).unwrap();
    assert_eq!(after.notes[0].text, "committed text");
    assert!(Index::checked(&kb, &after.k, &after.notes).is_err());
    let (current, idx) = memory::consistent(&kb).unwrap();
    assert_eq!(current.notes[0].text, "committed text");
    assert_eq!(
        idx.note_text(current.notes[0].id.as_str())
            .unwrap()
            .as_deref(),
        Some("committed text")
    );
    assert!(Index::checked(&kb, &changed.k, &changed.notes).is_err());
    assert_eq!(before.notes[0].text, "committed text");
}

#[test]
fn concurrent_kb_switch_does_not_reuse_another_digest() {
    use pith_core::{filer, memory};
    let (_dir_a, kb_a) = setup();
    let (_dir_b, kb_b) = setup();
    add(&kb_a, "alpha note", t0());
    add(&kb_b, "bravo note", t0());
    filer::rebuild(&kb_a).unwrap();
    filer::rebuild(&kb_b).unwrap();
    let (a1, idx_a) = memory::consistent(&kb_a).unwrap();
    let (b1, idx_b) = memory::consistent(&kb_b).unwrap();
    let (a2, idx_a2) = memory::consistent(&kb_a).unwrap();
    assert_eq!(a1.notes[0].text, "alpha note");
    assert_eq!(b1.notes[0].text, "bravo note");
    assert_eq!(a2.notes[0].text, "alpha note");
    assert_eq!(
        idx_a.note_text(a1.notes[0].id.as_str()).unwrap().as_deref(),
        Some("alpha note")
    );
    assert_eq!(
        idx_b.note_text(b1.notes[0].id.as_str()).unwrap().as_deref(),
        Some("bravo note")
    );
    assert_eq!(
        idx_a2
            .note_text(a2.notes[0].id.as_str())
            .unwrap()
            .as_deref(),
        Some("alpha note")
    );
}

#[test]
fn overlapping_kb_observations_do_not_reuse_another_digest() {
    use pith_core::{filer, index::Index, memory};
    use std::sync::{Arc, Barrier};
    use std::thread;

    let (_dir_a, kb_a) = setup();
    let (_dir_b, kb_b) = setup();
    add(&kb_a, "alpha note", t0());
    add(&kb_b, "bravo note", t0());
    filer::rebuild(&kb_a).unwrap();
    filer::rebuild(&kb_b).unwrap();
    let (cached_a, _) = memory::consistent(&kb_a).unwrap();
    let (before_b, _) = memory::consistent(&kb_b).unwrap();
    add(&kb_b, "bravo later", t0() + secs(1));
    let current_b = Memory::shared(&kb_b).unwrap();
    assert!(Index::checked(&kb_b, &current_b.k, &current_b.notes).is_err());

    let barrier = Arc::new(Barrier::new(2));
    let kb_a_thread = kb_a.clone();
    let kb_b_thread = kb_b.clone();
    let barrier_a = Arc::clone(&barrier);
    let barrier_b = Arc::clone(&barrier);
    let handle_a = thread::spawn(move || {
        barrier_a.wait();
        let mut texts = Vec::new();
        for _ in 0..20 {
            let (current, idx) = memory::consistent(&kb_a_thread).unwrap();
            texts.push((
                current.notes[0].text.clone(),
                idx.note_text(current.notes[0].id.as_str())
                    .unwrap()
                    .unwrap(),
            ));
        }
        texts
    });
    let handle_b = thread::spawn(move || {
        barrier_b.wait();
        let mut seen = Vec::new();
        for _ in 0..20 {
            let (current, idx) = memory::consistent(&kb_b_thread).unwrap();
            seen.push((
                current
                    .notes
                    .iter()
                    .map(|n| n.text.clone())
                    .collect::<Vec<_>>(),
                idx.search("later", 5).unwrap().len(),
            ));
        }
        seen
    });
    let texts_a = handle_a.join().unwrap();
    let seen_b = handle_b.join().unwrap();
    assert!(texts_a
        .iter()
        .all(|(note, indexed)| note == "alpha note" && indexed == "alpha note"));
    assert!(seen_b
        .iter()
        .all(|(notes, hits)| { notes.iter().any(|text| text == "bravo later") && *hits == 1 }));
    assert!(Index::checked(&kb_a, &cached_a.k, &cached_a.notes).is_ok());
    assert!(Index::checked(&kb_b, &before_b.k, &before_b.notes).is_err());
    assert!(Index::checked(&kb_b, &current_b.k, &current_b.notes).is_ok());
}

#[test]
fn public_checked_rejects_stale_inputs_even_with_cached_digest() {
    use pith_core::{filer, index::Index, memory};
    let (_dir, kb) = setup();
    add(&kb, "cached evidence", t0());
    filer::rebuild(&kb).unwrap();
    let (cached, _) = memory::consistent(&kb).unwrap();
    let warm = Memory::shared(&kb).unwrap();
    assert_eq!(warm.notes[0].text, "cached evidence");
    assert!(Index::checked(&kb, &warm.k, &warm.notes).is_ok());
    add(&kb, "later evidence", t0() + secs(1));
    let current = Memory::shared(&kb).unwrap();
    assert_eq!(current.notes.len(), 2);
    assert!(Index::checked(&kb, &current.k, &current.notes).is_err());
    let (fresh, idx) = memory::consistent(&kb).unwrap();
    assert_eq!(fresh.notes.len(), 2);
    assert_eq!(idx.search("later", 5).unwrap().len(), 1);
    assert!(Index::checked(&kb, &cached.k, &cached.notes).is_err());
    assert!(Index::checked(&kb, &fresh.k, &fresh.notes).is_ok());
}
