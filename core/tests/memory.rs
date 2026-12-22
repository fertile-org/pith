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
