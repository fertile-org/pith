//! A knowledge base folder: layout, device id, init/open.

use crate::text::{fold, nfc};
use crate::ids::{new_batch_id, new_device_id};
use anyhow::{bail, Context, Result};
use crate::entities::{EntityKind, EntityOp, EntityRecord, Registry};
use crate::ids::EntityId;
use crate::records::Status;
use crate::store;
use chrono::{Local, Timelike};
use fs4::FileExt;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

/// Canonical owner (`person/me`) as shown in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerInfo {
    pub name: String,
    pub aliases: Vec<String>,
}

const AGENTS_TEMPLATE: &str = include_str!("../templates/AGENTS.md");

#[derive(Debug, Clone)]
pub struct Kb {
    pub root: PathBuf,
    pub device: String,
}

impl Kb {
    pub fn init(root: &Path, owner: &str, aliases: &[String]) -> Result<Kb> {
        Self::init_inner(root, owner, aliases, None)
    }

    /// Like `init`, with a chosen device id (the eval needs repeatable requests).
    pub fn init_with_device(root: &Path, owner: &str, aliases: &[String], device: &str) -> Result<Kb> {
        Self::init_inner(root, owner, aliases, Some(device))
    }

    fn init_inner(root: &Path, owner: &str, aliases: &[String], device: Option<&str>) -> Result<Kb> {
        let owner = nfc(owner.trim());
        if owner.is_empty() {
            bail!("owner name must not be empty");
        }
        if root.join("facts").exists() || root.join("AGENTS.md").exists() || root.join(".pith").exists() {
            bail!("{} is already a knowledge base", root.display());
        }
        fs::create_dir_all(root)?;
        if let Some(d) = device {
            fs::create_dir_all(root.join(".pith"))?;
            fs::write(root.join(".pith").join("device"), format!("{d}\n"))?;
        }
        let device = load_or_create_device(root)?;
        let kb = Kb { root: root.to_path_buf(), device };
        fs::create_dir_all(kb.inbox_dir())?;
        fs::create_dir_all(kb.facts_dir())?;
        fs::create_dir_all(kb.state_dir())?;
        crate::knowledge_format::publish_default(root)?;
        fs::write(root.join(".gitignore"), ".pith/\n")?;
        fs::write(root.join("AGENTS.md"), AGENTS_TEMPLATE)?;
        kb.write_owner(&owner, aliases)?;
        if !root.join(".git").exists() {
            crate::git::init(root)?;
        }
        Ok(kb)
    }

    pub fn open(root: &Path) -> Result<Kb> {
        crate::knowledge_format::check(root)?;
        if !root.join("facts").is_dir() {
            bail!("{} is not a knowledge base (run `pith init`)", root.display());
        }
        activate_unmarked_format(root)?;
        let device = load_or_create_device(root)?;
        let kb = Kb { root: root.to_path_buf(), device };
        fs::create_dir_all(kb.inbox_dir())?;
        fs::create_dir_all(kb.facts_dir())?;
        let _ = crate::jobs::reopen(&kb);
        let _ = crate::jobs::reconcile(&kb);
        Ok(kb)
    }

    pub fn inbox_root(&self) -> PathBuf {
        self.root.join("inbox")
    }
    pub fn facts_root(&self) -> PathBuf {
        self.root.join("facts")
    }
    pub fn inbox_dir(&self) -> PathBuf {
        self.inbox_root().join(&self.device)
    }
    pub fn facts_dir(&self) -> PathBuf {
        self.facts_root().join(&self.device)
    }
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }
    pub fn pith_dir(&self) -> PathBuf {
        self.root.join(".pith")
    }

    /// Read-only owner name + aliases from the knowledge store.
    pub fn owner_info(&self) -> Result<OwnerInfo> {
        let knowledge = store::load(self)?;
        let reg = Registry::from_knowledge(&knowledge);
        let me = EntityId::new("person/me");
        let Some(ent) = reg.get(&me) else {
            bail!("owner person/me is missing from this knowledge base");
        };
        Ok(OwnerInfo {
            name: ent.name.clone(),
            aliases: ent.aliases.clone(),
        })
    }

    /// Append new aliases for `person/me` (trim, NFC, skip empties/dupes). Name stays read-only.
    pub fn add_owner_aliases(&self, aliases: &[String]) -> Result<usize> {
        let _lock = crate::filer::write_lock(self)?;
        let info = self.owner_info()?;
        let mut seen: HashSet<String> = std::iter::once(fold(&info.name))
            .chain(info.aliases.iter().map(|a| fold(a)))
            .collect();
        let batch = new_batch_id();
        let at = Local::now().fixed_offset().with_nanosecond(0).expect("zero nanos");
        let me = EntityId::new("person/me");
        let mut entities = Vec::new();
        for raw in aliases {
            let alias = nfc(raw.trim());
            if alias.is_empty() {
                continue;
            }
            let key = fold(&alias);
            if !seen.insert(key) {
                continue;
            }
            entities.push(EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Alias {
                    id: me.clone(),
                    alias,
                },
                status: Status::Confirmed,
                at,
            });
        }
        if entities.is_empty() {
            return Ok(0);
        }
        store::append_batch(self, &batch, &[], &entities, &[], at)?;
        Ok(entities.len())
    }

    fn write_owner(&self, owner: &str, aliases: &[String]) -> Result<()> {
        let batch = new_batch_id();
        let at = Local::now().fixed_offset().with_nanosecond(0).expect("zero nanos");
        let me = EntityId::new("person/me");
        let rec = |op| EntityRecord { batch: batch.clone(), op, status: Status::Confirmed, at };
        let mut entities = vec![rec(EntityOp::Create {
            id: me.clone(),
            kind: EntityKind::Person,
            name: owner.to_string(),
        })];
        let mut seen = std::collections::HashSet::new();
        let all = std::iter::once(owner.to_string()).chain(aliases.iter().map(|a| nfc(a.trim())));
        for alias in all.filter(|a| !a.is_empty() && seen.insert(a.clone())) {
            entities.push(rec(EntityOp::Alias { id: me.clone(), alias }));
        }
        store::append_batch(self, &batch, &[], &entities, &[], at)
    }
}

/// Unmarked knowledge bases are format 1 until open publishes the default.
/// An explicit `FORMAT` of `1` stays format 1. Never remove the marker.
fn activate_unmarked_format(root: &Path) -> Result<()> {
    if !crate::knowledge_format::marker_missing(root)? {
        return Ok(());
    }
    let kb = Kb {
        root: root.to_path_buf(),
        device: String::new(),
    };
    let _write = crate::filer::write_lock(&kb)?;
    fs::create_dir_all(kb.pith_dir())?;
    let inbox = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(kb.pith_dir().join("inbox.lock"))
        .context("opening inbox lock")?;
    FileExt::lock(&inbox).context("locking inbox")?;
    let result = (|| -> Result<()> {
        crate::knowledge_format::check(root)?;
        if crate::knowledge_format::marker_missing(root)? {
            crate::knowledge_format::publish_default(root)?;
        }
        Ok(())
    })();
    let _ = FileExt::unlock(&inbox);
    result
}

fn load_or_create_device(root: &Path) -> Result<String> {
    let path = root.join(".pith").join("device");
    if let Ok(s) = fs::read_to_string(&path) {
        let s = s.trim();
        if !s.is_empty() {
            return Ok(s.to_string());
        }
    }
    fs::create_dir_all(root.join(".pith"))?;
    let id = new_device_id();
    fs::write(&path, format!("{id}\n")).with_context(|| format!("writing {}", path.display()))?;
    Ok(id)
}
