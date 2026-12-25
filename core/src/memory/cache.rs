use super::*;
use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

#[derive(Default)]
struct Cache(Option<(PathBuf, Arc<Memory>)>);

// Chrono equality ignores offsets. Local dates and the serialized index stamp depend on them.
fn same_inputs(old: &Memory, notes: &[Note], k: &Knowledge) -> bool {
    old.k.scoped_identity == k.scoped_identity
        && old.k.records.len() == k.records.len()
        && old
            .k
            .records
            .iter()
            .zip(&k.records)
            .all(|(a, b)| a.same_source(b))
        && crate::assertions::same_history(&old.k.assertions, &k.assertions)
        && old.k.entities == k.entities
        && old.k.filed == k.filed
        && old.k.batch_ends == k.batch_ends
        && old.k.warnings == k.warnings
        && old.notes == notes
        && old
            .notes
            .iter()
            .zip(notes)
            .all(|(a, b)| a.captured_at.offset() == b.captured_at.offset())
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
                let mut k = k;
                for note in &notes {
                    k.captured.insert(note.id.clone(), note.captured_at);
                }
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

    #[test]
    fn signed_zero_refreshes_original_and_replacement_metrics() {
        use serde_json::json;
        for replacement in [false, true] {
            let input = |value: f64| {
                let mut k = Knowledge::default();
                let at = "2026-12-12T10:00:00+07:00";
                k.records.push(
                    serde_json::from_value(json!({
                        "kind":"fact","id":"f","note":"n","batch":"b","type":"metric",
                        "name":"count","value": if replacement { 1.0 } else { value },
                        "quote":"q","status":"confirmed","by":"t","at":at
                    }))
                    .unwrap(),
                );
                if replacement {
                    k.records.push(
                        serde_json::from_value(json!({
                            "kind":"correction","id":"c","batch":"bc","op":"replace","fact":"f",
                            "with":{"type":"metric","name":"count","value":value},
                            "source":"owner","status":"confirmed","at":at
                        }))
                        .unwrap(),
                    );
                }
                k
            };
            let mut c = Cache::default();
            let old = c.observe("kb".into(), vec![], input(0.0));
            let new = c.observe("kb".into(), vec![], input(-0.0));
            assert!(!Arc::ptr_eq(&old, &new));
            assert_eq!(old.st.metrics["count"].latest.0.to_bits(), 0.0f64.to_bits());
            assert_eq!(
                new.st.metrics["count"].latest.0.to_bits(),
                (-0.0f64).to_bits()
            );
        }
    }
}
