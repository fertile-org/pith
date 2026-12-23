mod common;

use pith_core::{filer, git, inbox, index, kb::Kb, memory, store, views};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[test]
fn stale_writer() {
    let (_dir, kb) = common::setup();
    let facts = store::load(&kb).unwrap();
    let notes = inbox::read_all(&kb).unwrap();
    let marker = kb.facts_root().join("FORMAT");
    std::fs::write(&marker, "999\n").unwrap();
    assert!(Kb::open(&kb.root).is_err());
    assert!(inbox::append(&kb, "stale writer", common::t0()).is_err());
    assert!(kb.add_owner_aliases(&["unsafe".into()]).is_err());
    std::fs::remove_file(marker).unwrap();
    assert_eq!(store::load(&kb).unwrap(), facts);
    assert_eq!(inbox::read_all(&kb).unwrap(), notes);
}

#[test]
fn format_two_refuses_all_writes_from_a_stale_handle() {
    let (_dir, kb) = common::setup();
    common::add(&kb, "Original inbox note", common::t0());
    let before = memory::Memory::shared(&kb).unwrap();
    let marker = kb.facts_root().join("FORMAT");
    fs::write(&marker, "2\n").unwrap();
    let original = tree_snapshot(&kb.root);

    let Err(error) = Kb::open(&kb.root) else {
        panic!("a format-one build opened format two");
    };
    assert!(error.to_string().contains("Upgrade Pith"));
    assert!(inbox::append(&kb, "Rejected note", common::t0()).is_err());
    assert!(kb.add_owner_aliases(&["Rejected alias".into()]).is_err());
    let batch = pith_core::ids::new_batch_id();
    assert!(store::append_batch(&kb, &batch, &[], &[], &[], common::t0()).is_err());
    assert!(filer::rebuild(&kb).is_err());
    assert!(filer::acquire_worker_lock(&kb).is_err());
    assert!(filer::after_write(&kb, "Rejected write").is_err());
    assert!(git::commit(&kb.root, "Rejected commit").is_err());
    assert!(index::rebuild(&kb, &before.k, &before.notes, &before.st).is_err());
    assert!(index::refresh_locked(&kb, &before.k, &before.notes, &before.st).is_err());
    assert!(index::append_locked(&kb, &before, &before).is_err());
    assert!(memory::consistent(&kb).is_err());
    assert!(views::write_all(&kb, &before.st, &before.reg, &before.notes).is_err());

    assert_eq!(tree_snapshot(&kb.root), original);
}

#[test]
fn marker_accepts_one_and_propagates_read_errors() {
    let (_dir, kb) = common::setup();
    let marker = kb.facts_root().join("FORMAT");

    fs::write(&marker, "1\n").unwrap();
    Kb::open(&kb.root).unwrap();
    inbox::append(&kb, "Format one", common::t0()).unwrap();
    git::commit(&kb.root, "Format one").unwrap();
    let output = std::process::Command::new("git")
        .args(["show", "HEAD:facts/FORMAT"])
        .current_dir(&kb.root)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"1\n");

    fs::remove_file(&marker).unwrap();
    fs::create_dir(&marker).unwrap();
    let error = inbox::append(&kb, "Rejected note", common::t0()).unwrap_err();
    let cause = error.downcast_ref::<std::io::Error>().unwrap();
    assert_ne!(cause.kind(), std::io::ErrorKind::NotFound);
    assert!(error.to_string().contains(marker.to_string_lossy().as_ref()));
}

#[test]
fn concurrent_owner_alias_appends_deduplicate() {
    let (_dir, kb) = common::setup();
    let start = std::sync::Barrier::new(2);
    let mut counts = std::thread::scope(|scope| {
        let add = || {
            start.wait();
            kb.add_owner_aliases(&["Concurrent alias".into()]).unwrap()
        };
        let first = scope.spawn(add);
        let second = scope.spawn(add);
        [first.join().unwrap(), second.join().unwrap()]
    });
    counts.sort();
    assert_eq!(counts, [0, 1]);
}

fn tree_snapshot(root: &Path) -> BTreeMap<PathBuf, Option<[u8; 32]>> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if entry.file_type().unwrap().is_dir() {
                entries.insert(relative, None);
                pending.push(path);
            } else {
                let bytes = fs::read(path).unwrap();
                entries.insert(relative, Some(Sha256::digest(bytes).into()));
            }
        }
    }
    entries
}
