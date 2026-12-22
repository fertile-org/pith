use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

fn digest(value: &impl serde::Serialize) -> Result<Vec<u8>> {
    let mut h = Sha256::new();
    serde_json::to_writer(&mut h, value)?;
    Ok(h.finalize().to_vec())
}

pub(super) fn source(k: &Knowledge, notes: &[Note]) -> Result<Vec<u8>> {
    let mut h = Sha256::new();
    serde_json::to_writer(&mut h, &(1u32, &k.records, &k.entities, &k.filed, &k.batch_ends))?;
    for n in notes {
        serde_json::to_writer(&mut h, &(&n.id, &n.device, n.captured_at, &n.text))?;
    }
    Ok(h.finalize().to_vec())
}

type Previous = BTreeMap<(String, String), (Vec<u8>, Option<i64>)>;

fn remove(tx: &rusqlite::Transaction<'_>, kind: &str, id: &str, row: Option<i64>) -> Result<()> {
    let sql = match kind {
        "note" => "DELETE FROM notes WHERE id=?1",
        "fact" => "DELETE FROM facts WHERE id=?1",
        "item" => "DELETE FROM items WHERE id=?1",
        _ => anyhow::bail!("unknown projection kind"),
    };
    anyhow::ensure!(tx.execute(sql, [id])? == 1, "missing projection row");
    if let Some(row) = row {
        let deleted = tx
            .execute("DELETE FROM search WHERE rowid=?1 AND kind=?2 AND ref_id=?3", params![row, kind, id])?;
        anyhow::ensure!(deleted == 1, "invalid search mapping");
    }
    tx.execute("DELETE FROM manifest WHERE kind=?1 AND id=?2", params![kind, id])?;
    Ok(())
}

fn put(
    tx: &rusqlite::Transaction<'_>,
    old: &mut Previous,
    kind: &str,
    id: &str,
    fingerprint: Vec<u8>,
    text: Option<&str>,
    insert: impl FnOnce() -> rusqlite::Result<usize>,
) -> Result<usize> {
    if let Some((prior, row)) = old.remove(&(kind.to_owned(), id.to_owned())) {
        if prior == fingerprint {
            return Ok(0);
        }
        remove(tx, kind, id, row)?;
    }
    insert()?;
    let row = if let Some(s) = text {
        tx.prepare_cached("INSERT INTO search(kind,ref_id,text) VALUES (?1,?2,?3)")?
            .execute(params![kind, id, s])?;
        Some(tx.last_insert_rowid())
    } else {
        None
    };
    tx.prepare_cached("INSERT INTO manifest(kind,id,digest,search_id) VALUES (?1,?2,?3,?4)")?
        .execute(params![kind, id, fingerprint, row])?;
    Ok(1)
}

pub(super) fn apply(
    tx: &rusqlite::Transaction<'_>,
    k: &Knowledge,
    notes: &[Note],
    state: &State,
) -> Result<usize> {
    let mut old = tx
        .prepare("SELECT kind,id,digest,search_id FROM manifest")?
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?))))?
        .collect::<rusqlite::Result<Previous>>()?;
    let mut changed = 0;
    let reg = Registry::from_knowledge(k);
    let canon = |id: &EntityId| reg.get(id).map(|e| e.id.clone()).unwrap_or_else(|| id.clone());
    let filed: HashSet<_> = k.filed.iter().filter(|l| is_filed(l)).map(|l| &l.note).collect();
    let captured: std::collections::HashMap<_, _> = notes.iter().map(|n| (&n.id, n.captured_at)).collect();

    {
        let mut n_ins = tx.prepare("INSERT INTO notes VALUES (?1,?2,?3,?4,?5)")?;
        for n in notes {
            let filed_flag = filed.contains(&n.id) as i64;
            let at = n.captured_at.to_rfc3339();
            changed += put(
                tx,
                &mut old,
                "note",
                n.id.as_str(),
                digest(&(&n.device, &at, &n.text, filed_flag))?,
                Some(&n.text),
                || n_ins.execute(params![n.id.as_str(), n.device, at, n.text, filed_flag]),
            )?;
        }
        let mut f_ins = tx.prepare("INSERT INTO facts VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)")?;
        for f in state.facts.values() {
            let mut ents: Vec<EntityId> = f.body.entities().iter().map(|e| canon(e)).collect();
            ents.extend(f.speaker.iter().map(|e| canon(e)));
            ents.sort();
            ents.dedup();
            let entity = format!("|{}|", ents.iter().map(|e| e.as_str()).collect::<Vec<_>>().join("|"));
            let (from, to) = match &f.when {
                Some(w) => day(w),
                None => {
                    let d = captured.get(&f.note).map_or(f.at.date_naive(), |c| c.date_naive());
                    (d, d)
                }
            };
            let op = serde_json::to_value(&f.body)
                .ok()
                .and_then(|v| v.get("op").and_then(|o| o.as_str().map(str::to_string)));
            let json = serde_json::to_string(f)?;
            changed += put(
                tx,
                &mut old,
                "fact",
                f.id.as_str(),
                digest(&(&json, &entity, from, to))?,
                Some(&f.quote),
                || {
                    f_ins.execute(params![
                        f.id.as_str(),
                        f.note.as_str(),
                        f.body.type_name(),
                        op,
                        entity,
                        from.to_string(),
                        to.to_string(),
                        f.quote,
                        tag(&f.status),
                        json
                    ])
                },
            )?;
        }
        let mut i_ins = tx.prepare("INSERT INTO items VALUES (?1,?2,?3,?4,?5,?6,?7)")?;
        for (id, it) in &state.items {
            let due = it.due.as_ref().map(|w| day(w).0.to_string());
            changed += put(
                tx,
                &mut old,
                "item",
                id.as_str(),
                digest(&(&it.owner, it.status, it.since, &due, &it.project, it.confirmed))?,
                None,
                || {
                    i_ins.execute(params![
                        id.as_str(),
                        it.owner.as_ref().map(|o| o.as_str()),
                        tag(&it.status),
                        it.since.map(|d| d.to_string()),
                        due,
                        it.project.as_ref().map(|p| p.as_str()),
                        it.confirmed as i64
                    ])
                },
            )?;
        }
    }
    changed += old.len();
    for ((kind, id), (_, row)) in old {
        remove(tx, &kind, &id, row)?;
    }
    tx.execute(
        "INSERT INTO checkpoint(singleton,source) VALUES(1,?1)
        ON CONFLICT(singleton) DO UPDATE SET source=excluded.source
        WHERE checkpoint.source<>excluded.source",
        [source(k, notes)?],
    )?;
    Ok(changed)
}
