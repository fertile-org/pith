use super::{add, file, secs, setup, t0};
use chrono::{DateTime, FixedOffset, NaiveDate};
use pith_core::{
    entities::{entity_id, EntityKind, EntityOp, EntityRecord},
    ids::{BatchId, EntityId, FactId, NoteId},
    inbox::Note,
    kb::Kb,
    records::{Fact, FactBody, FiledLine, ItemOp, ItemStatus, Outcome, Record, Status, When},
    store,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use tempfile::TempDir;

const HARBOR: &str = include_str!("../../../fixtures/memory/v1/harbor.json");
const DEV: &str = include_str!("../../../fixtures/memory/v1/dev.jsonl");
const HELD_OUT: &str = include_str!("../../../fixtures/memory/v1/held_out.jsonl");

#[derive(Debug, Deserialize)]
pub struct Case {
    pub version: u32,
    pub id: String,
    pub history: Vec<(String, String, String, ItemStatus)>,
    pub gap: i64,
    pub at: DateTime<FixedOffset>,
    pub text: String,
    pub relevant: Vec<String>,
    pub exclude: Vec<String>,
    pub parent: Option<String>,
    pub status: Option<ItemStatus>,
    pub effective: Option<NaiveDate>,
    pub basis: Option<String>,
    pub planned: Option<NaiveDate>,
    pub condition: Option<String>,
    pub actual_restart: Option<NaiveDate>,
    pub follow_up: Option<String>,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub intent: String,
    #[serde(default)]
    pub ambiguity: String,
    #[serde(default)]
    pub automatic_target: Option<String>,
    #[serde(default)]
    pub expected_questions: Vec<String>,
    #[serde(default)]
    pub active_sources: Vec<String>,
    #[serde(default)]
    pub forbidden_sources: Vec<String>,
}

pub fn harbor() -> Case {
    serde_json::from_str(HARBOR).unwrap()
}

pub fn dataset() -> impl Iterator<Item = (&'static str, Case)> {
    [("dev", DEV), ("held_out", HELD_OUT)]
        .into_iter()
        .flat_map(|(split, lines)| {
            lines
                .lines()
                .map(move |line| (split, serde_json::from_str(line).unwrap()))
        })
}

#[derive(Debug, PartialEq, Eq)]
pub struct Source {
    pub item: EntityId,
    pub note: NoteId,
    pub fact: FactId,
}

pub struct Fixture {
    pub dir: TempDir,
    pub kb: Kb,
    pub sources: BTreeMap<String, Source>,
}

impl Fixture {
    pub fn seed(case: &Case) -> Self {
        Self::seed_with_format(case, 1)
    }

    /// Seed a disposable fixture. Format 2 keeps the default `facts/FORMAT`
    /// written at init, before any history, so scoped identity and the
    /// event-clause gate apply from the first batch. Format 1 writes an
    /// explicit `FORMAT` of `1` because a missing marker is upgraded on open.
    pub fn seed_with_format(case: &Case, format: u32) -> Self {
        assert!(
            format == 1 || format == 2,
            "unsupported knowledge format {format}"
        );
        pith_core::ids::with_seed(427, || {
            let (dir, kb) = setup();
            std::fs::write(kb.facts_root().join("FORMAT"), format!("{format}\n")).unwrap();
            let history_at = t0()
                .naive_local()
                .and_local_timezone(*case.at.offset())
                .single()
                .unwrap();
            let mut projects = BTreeSet::new();
            let mut items = BTreeSet::new();
            let mut sources = BTreeMap::new();

            for (i, (key, project, title, status)) in case.history.iter().enumerate() {
                let at = history_at + secs(60 * i as i64);
                let batch = BatchId::new(format!("b_history_{i:03}"));
                let note = add(
                    &kb,
                    &format!(
                        "{project}: {title} ({})",
                        serde_json::to_value(status).unwrap().as_str().unwrap()
                    ),
                    at,
                );
                let project_id = entity_id(EntityKind::Project, project);
                // Put the project in the stable ID so equal display names survive.
                let item = entity_id(EntityKind::Item, &format!("{project} {title}"));
                let create = |kind, id, name| EntityRecord {
                    batch: batch.clone(),
                    op: EntityOp::Create { id, kind, name },
                    status: Status::Confirmed,
                    at,
                };
                let new_item = items.insert(item.clone());
                let mut entities = Vec::new();
                if new_item {
                    entities.push(create(EntityKind::Item, item.clone(), title.clone()));
                }
                if projects.insert(project) {
                    entities.push(create(
                        EntityKind::Project,
                        project_id.clone(),
                        project.clone(),
                    ));
                }
                let fact = FactId::new(format!("f_history_{i:03}"));
                let row = Record::Fact(Fact {
                    id: fact.clone(),
                    note: note.id.clone(),
                    batch: batch.clone(),
                    body: FactBody::Item {
                        op: if new_item {
                            ItemOp::Create
                        } else {
                            ItemOp::Status
                        },
                        item: item.clone(),
                        project: Some(project_id),
                        to_status: Some(*status),
                        to: None,
                        due: None,
                        text: None,
                    },
                    when: Some(When::Day(at.date_naive())),
                    when_text: None,
                    quote: note.text,
                    speaker: None,
                    status: Status::Confirmed,
                    doubts: vec![],
                    by: "synthetic fixture".into(),
                    at,
                });
                let filed = FiledLine {
                    note: note.id.clone(),
                    batch: batch.clone(),
                    outcome: Outcome::Filed,
                    at,
                };
                store::append_batch(&kb, &batch, &[row], &entities, &[filed], at).unwrap();
                assert!(sources
                    .insert(
                        key.clone(),
                        Source {
                            item,
                            note: note.id,
                            fact
                        }
                    )
                    .is_none());
            }
            for i in 0..case.gap {
                let at = history_at + secs(86_400 + 60 * i);
                let item = format!("Inventory audit {i:02}");
                let note = add(&kb, &format!("{item} completed"), at);
                let raw = json!({
                    "type": "item", "op": "create", "item": item,
                    "to_status": "done", "quote": note.text
                });
                file_note(&kb, &dir.path().join("replay"), &note, vec![raw]);
            }
            Self { dir, kb, sources }
        })
    }
}

pub fn file_note(kb: &Kb, replay: &Path, note: &Note, facts: Vec<Value>) {
    let reply = json!({"notes": [{
        "note": note.id, "no_facts": facts.is_empty(), "facts": facts, "corrections": []
    }]});
    let report = file(
        kb,
        replay,
        std::slice::from_ref(note),
        reply,
        note.captured_at,
    );
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.filed, usize::from(!facts.is_empty()));
}

pub fn dataset_revision() -> String {
    use sha2::{Digest, Sha256};

    let mut digest = Sha256::new();
    for data in [HARBOR, DEV, HELD_OUT] {
        digest.update((data.len() as u64).to_be_bytes());
        digest.update(data.as_bytes());
    }
    format!("sha256:{:x}", digest.finalize())
}

// Pin the product independently from the fixture commit and evaluation harness.
pub const PHASE_ONE_PRODUCT: &str =
    "sha256:c660b637e421ba5fae36d9cf65621162cee44a423cb770b3d0420c4436d5830e";

pub fn product_revision(root: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};

    fn collect(root: &Path, relative: &Path, paths: &mut BTreeSet<String>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(root.join(relative))? {
            let entry = entry?;
            let path = relative.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                collect(root, &path, paths)?;
            } else {
                paths.insert(
                    path.to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/"),
                );
            }
        }
        Ok(())
    }

    let mut paths: BTreeSet<String> = [
        "Cargo.lock",
        "Cargo.toml",
        "core/Cargo.toml",
        "connectors/Cargo.toml",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for path in ["build.rs", "core/build.rs", "connectors/build.rs"] {
        if root.join(path).try_exists()? {
            paths.insert(path.into());
        }
    }
    for dir in [
        "core/src",
        "core/prompts",
        "core/templates",
        "connectors/src",
    ] {
        collect(root, Path::new(dir), &mut paths)?;
    }

    let mut digest = Sha256::new();
    for path in paths {
        let bytes = std::fs::read(root.join(&path))?;
        digest.update((path.len() as u64).to_be_bytes());
        digest.update(path.as_bytes());
        digest.update((bytes.len() as u64).to_be_bytes());
        digest.update(bytes);
    }
    Ok(format!("sha256:{:x}", digest.finalize()))
}
