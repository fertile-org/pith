use super::*;
use crate::records::Record;
use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

#[derive(Default)]
struct Cache(Option<(PathBuf, Arc<Memory>)>);

// Chrono equality ignores offsets. Local dates and the serialized index stamp depend on them.
fn same_inputs(old: &Memory, notes: &[Note], k: &Knowledge) -> bool {
    let offset = |r: &Record| match r {
        Record::Fact(f) => *f.at.offset(),
        Record::Correction(c) => *c.at.offset(),
    };
    old.k == *k
        && old.notes == notes
        && old
            .notes
            .iter()
            .zip(notes)
            .all(|(a, b)| a.captured_at.offset() == b.captured_at.offset())
        && old
            .k
            .records
            .iter()
            .map(offset)
            .eq(k.records.iter().map(offset))
        && old
            .k
            .entities
            .iter()
            .zip(&k.entities)
            .all(|(a, b)| a.at.offset() == b.at.offset())
        && old
            .k
            .filed
            .iter()
            .zip(&k.filed)
            .all(|(a, b)| a.at.offset() == b.at.offset())
        && old
            .k
            .batch_ends
            .values()
            .zip(k.batch_ends.values())
            .all(|(a, b)| a.offset() == b.offset())
}

impl Cache {
    fn observe(&mut self, root: PathBuf, notes: Vec<Note>, k: Knowledge) -> Arc<Memory> {
        let m = match self.0.as_ref().filter(|(path, _)| path == &root) {
            Some((_, old)) if same_inputs(old, &notes, &k) => return Arc::clone(old),
            Some((_, old)) => {
                let reg = Registry::from_knowledge(&k);
                let (st, _) = state::advance(old, &k, &notes, &reg);
                Memory { notes, k, reg, st }
            }
            None => Memory::from_parts(notes, k),
        };
        let shared = Arc::new(m);
        self.0 = Some((root, Arc::clone(&shared)));
        shared
    }
}

pub(super) fn observe(kb: &Kb, notes: Vec<Note>, k: Knowledge) -> Result<Arc<Memory>> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let root = kb.root.canonicalize()?;
    let cache = CACHE.get_or_init(Default::default);
    let mut c = cache.lock().unwrap_or_else(|mut e| {
        **e.get_mut() = Cache::default();
        cache.clear_poison();
        e.into_inner()
    });
    Ok(c.observe(root, notes, k))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_reuse() {
        let mut c = Cache::default();
        let a = PathBuf::from("a");
        let first = c.observe(a.clone(), vec![], Knowledge::default());
        let second = c.observe(a, vec![], Knowledge::default());
        assert!(Arc::ptr_eq(&first, &second));
        let other = c.observe(PathBuf::from("b"), vec![], Knowledge::default());
        assert!(!Arc::ptr_eq(&first, &other));
    }
}
