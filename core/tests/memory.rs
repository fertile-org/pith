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
