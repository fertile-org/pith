mod common;
use common::*;
use pith_core::{config::Config, entities::Registry, inbox, memory::Memory, state, store};

#[test]
fn snapshot_matches_replay() {
    let (_dir, kb) = setup();
    let n = add(&kb, "Topup voucher", t0());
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
