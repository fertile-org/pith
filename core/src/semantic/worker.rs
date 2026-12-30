//! Background embedding jobs: encode outside locks, publish only matching revisions.

use super::assets;
#[cfg(not(feature = "semantic"))]
use super::FakeEncoder;
use super::{chunk_passage, encode_passages, Encoder};
use crate::entities::EntityKind;
use crate::jobs::{self, Job, Jobs, KIND_EMBED, KIND_MAINTENANCE};
use crate::kb::Kb;
use crate::memory::Memory;
use crate::records::{FactBody, IdeaOp, ItemOp};
use anyhow::{bail, Result};
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn default_generation() -> String {
    "multilingual-e5-small:int8:e5-prefix-v1".into()
}

pub fn content_revision(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn meaningful_event(body: &FactBody) -> Option<String> {
    match body {
        FactBody::Item { op, text, .. } => match op {
            ItemOp::Assign | ItemOp::Status | ItemOp::Due | ItemOp::LinkProject => None,
            ItemOp::Create | ItemOp::Comment | ItemOp::Plan => {
                text.as_ref().filter(|t| !t.trim().is_empty()).cloned()
            }
        },
        FactBody::Decision { text, .. } => Some(text.clone()),
        FactBody::Shipped { what, impact, .. } => Some(match impact {
            Some(impact) if !impact.is_empty() => format!("{what}. {impact}"),
            _ => what.clone(),
        }),
        FactBody::Metric { name, value, unit } => Some(match unit {
            Some(unit) => format!("{name} {value} {unit}"),
            None => format!("{name} {value}"),
        }),
        FactBody::Meeting {
            meeting_kind,
            attendees,
        } => Some(format!(
            "{} {}",
            meeting_kind.clone().unwrap_or_else(|| "meeting".into()),
            attendees
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        )),
        FactBody::Idea { op, text, .. } => match op {
            IdeaOp::Status => None,
            IdeaOp::Log => Some(text.clone()),
        },
        FactBody::Note { tags } => {
            if tags.is_empty() {
                None
            } else {
                Some(tags.join(" "))
            }
        }
    }
}

fn project_id(id: &crate::ids::EntityId) -> String {
    id.as_str().to_string()
}

fn fact_project(memory: &Memory, fact: &crate::records::Fact) -> Option<String> {
    match &fact.body {
        FactBody::Item { item, project, .. } => project.as_ref().map(project_id).or_else(|| {
            memory
                .st
                .items
                .get(item)
                .and_then(|state| state.project.as_ref())
                .map(project_id)
        }),
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => {
            project.as_ref().map(project_id)
        }
        _ => None,
    }
}

fn entity_project(memory: &Memory, entity: &crate::entities::Entity) -> Option<String> {
    match entity.kind {
        EntityKind::Project => Some(project_id(&entity.id)),
        EntityKind::Item => memory
            .st
            .items
            .get(&entity.id)
            .and_then(|state| state.project.as_ref())
            .map(project_id),
        EntityKind::Person => None,
    }
}

#[derive(Clone)]
struct DesiredObject {
    id: String,
    revision: String,
    text: String,
    project: Option<String>,
}

/// Eligible objects: note passages, meaningful events, entity names, scoped aliases.
fn desired(kb: &Kb) -> Result<Vec<DesiredObject>> {
    let memory = Memory::shared(kb)?;
    let mut out = Vec::new();
    for note in &memory.notes {
        if note.text.trim().is_empty() {
            continue;
        }
        let id = format!("note:{}", note.id.as_str());
        out.push(DesiredObject {
            revision: content_revision(&note.text),
            text: note.text.clone(),
            project: None,
            id,
        });
    }
    for fact in memory.st.facts.values() {
        if let Some(text) = meaningful_event(&fact.body) {
            let id = format!("fact:{}", fact.id.as_str());
            out.push(DesiredObject {
                revision: content_revision(&text),
                project: fact_project(&memory, fact),
                text,
                id,
            });
        }
    }
    for entity in memory.reg.all() {
        let id = format!("entity:{}", entity.id.as_str());
        let project = entity_project(&memory, entity);
        out.push(DesiredObject {
            revision: content_revision(&entity.name),
            text: entity.name.clone(),
            project: project.clone(),
            id,
        });
        for alias in &entity.aliases {
            let object_id = format!("alias:{}::{}", entity.id.as_str(), alias);
            out.push(DesiredObject {
                revision: content_revision(alias),
                text: alias.clone(),
                project: project.clone(),
                id: object_id,
            });
        }
        for alias in memory.reg.scoped_aliases(None, &entity.id) {
            let object_id = format!("alias:{}::{}", entity.id.as_str(), alias);
            out.push(DesiredObject {
                revision: content_revision(alias),
                text: alias.to_string(),
                project: project.clone(),
                id: object_id,
            });
        }
        if entity.kind == EntityKind::Project {
            for other in memory.reg.all() {
                for alias in memory.reg.scoped_aliases(Some(&entity.id), &other.id) {
                    let object_id = format!(
                        "alias:{}:{}:{}",
                        other.id.as_str(),
                        entity.id.as_str(),
                        alias
                    );
                    out.push(DesiredObject {
                        revision: content_revision(alias),
                        text: alias.to_string(),
                        project: Some(project_id(&entity.id)),
                        id: object_id,
                    });
                }
            }
        }
    }
    if crate::summaries::enabled(kb) {
        if let Ok(objects) = crate::summaries::current_objects(kb) {
            for (id, revision, text, project) in objects {
                out.push(DesiredObject {
                    id,
                    revision,
                    text,
                    project,
                });
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}

/// Eligible objects: note passages, meaningful events, entity names, scoped aliases.
pub fn desired_objects(kb: &Kb) -> Result<Vec<(String, String, String)>> {
    Ok(desired(kb)?
        .into_iter()
        .map(|object| (object.id, object.revision, object.text))
        .collect())
}

fn current_pair(
    kb: &Kb,
    jobs: &Jobs,
    object_id: &str,
    generation: &str,
) -> Result<Option<(String, String)>> {
    if jobs.closed()? || !kb.root.join("facts").is_dir() {
        return Ok(None);
    }
    if assets::embeddings_disabled() {
        return Ok(None);
    }
    let active = jobs.active_generation()?;
    let building = jobs.meta("building_generation")?.unwrap_or_default();
    let current_generation =
        if generation == active || (!building.is_empty() && generation == building) {
            generation.to_string()
        } else {
            active
        };
    Ok(desired(kb)?
        .into_iter()
        .find(|object| object.id == object_id)
        .map(|object| (object.revision, current_generation)))
}

fn object_record(kb: &Kb, object_id: &str) -> Result<Option<DesiredObject>> {
    Ok(desired(kb)?
        .into_iter()
        .find(|object| object.id == object_id))
}

fn verified_encoder(assets_dir: &Path) -> Option<Box<dyn Encoder>> {
    #[cfg(feature = "semantic")]
    {
        if !assets::assets_ready_in(assets_dir) {
            return None;
        }
        match super::OnnxEncoder::open_from(assets_dir) {
            Ok(model) => Some(Box::new(model)),
            Err(_) => None,
        }
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = assets_dir;
        Some(Box::new(FakeEncoder))
    }
}

fn publish_vectors(
    kb: &Kb,
    generation: &str,
    object_id: &str,
    revision: &str,
    project: Option<&str>,
    embeddings: &[Vec<f32>],
    chunks: &[super::TextChunk],
) -> Result<()> {
    #[cfg(feature = "semantic")]
    {
        use super::{GenerationSpec, Passage, VectorReader};
        let mut reader = if super::sidecar_path(kb).exists() {
            VectorReader::open(kb).or_else(|_| VectorReader::create(kb))?
        } else {
            VectorReader::create(kb)?
        };
        let spec = GenerationSpec {
            id: generation.into(),
            model: generation.into(),
            tokenizer: "e5-small".into(),
            prep: "e5-prefix-v1".into(),
        };
        reader.ensure_generation(&spec)?;
        let active = Jobs::open(kb)?.active_generation()? == generation;
        if active {
            let current_active = reader.active_generation().ok().flatten();
            if current_active.is_none() {
                let _ = reader.set_active(generation);
            }
        }
        reader.remove_superseded(generation, object_id, revision)?;
        for (part, (chunk, embedding)) in chunks.iter().zip(embeddings).enumerate() {
            reader.put_passage(
                generation,
                &Passage {
                    object_id: object_id.into(),
                    revision: revision.into(),
                    part: part as i64,
                    project: project.map(str::to_string),
                    start_byte: chunk.start as i64,
                    end_byte: chunk.end as i64,
                    embedding: embedding.clone(),
                },
            )?;
        }
        Ok(())
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = (
            kb, generation, object_id, revision, project, embeddings, chunks,
        );
        Ok(())
    }
}

fn unpublish_vectors(kb: &Kb, generation: &str, object_id: &str) -> Result<()> {
    #[cfg(feature = "semantic")]
    {
        if super::sidecar_path(kb).exists() {
            if let Ok(mut reader) = super::VectorReader::open(kb) {
                reader.remove_object(generation, object_id)?;
            }
        }
        Ok(())
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = (kb, generation, object_id);
        Ok(())
    }
}

/// Publish one embedding job after a revision and generation recheck.
pub fn publish_job(kb: &Kb, job: &Job) -> Result<bool> {
    publish_job_in(kb, job, &assets::cache_dir())
}

fn publish_job_in(kb: &Kb, job: &Job, assets_dir: &Path) -> Result<bool> {
    let Some(encoder) = verified_encoder(assets_dir) else {
        return Ok(false);
    };
    let jobs = Jobs::open(kb)?;
    let before = jobs.published_revision(&job.object_id, &job.generation)?;
    run_embed(kb, &jobs, job, encoder.as_ref())?;
    let after = jobs.published_revision(&job.object_id, &job.generation)?;
    let _ = before;
    Ok(after.as_deref() == Some(job.revision.as_str()))
}

fn run_embed(kb: &Kb, jobs: &Jobs, job: &Job, encoder: &dyn Encoder) -> Result<()> {
    let Some(object) = object_record(kb, &job.object_id)? else {
        jobs.unpublish(&job.object_id, &job.generation)?;
        unpublish_vectors(kb, &job.generation, &job.object_id)?;
        return Ok(());
    };
    // Encode outside KB and index locks.
    let mut chunks = chunk_passage(&object.text);
    if chunks.is_empty() && !object.text.is_empty() {
        chunks.push(crate::semantic::TextChunk {
            start: 0,
            end: object.text.len(),
            text: object.text.clone(),
        });
    }
    let texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
    let embeddings = encode_passages(encoder, &texts)?;
    let current = current_pair(kb, jobs, &job.object_id, &job.generation)?;
    let current_refs = current
        .as_ref()
        .map(|(revision, generation)| (revision.as_str(), generation.as_str()));
    if !jobs::publishable((&job.revision, &job.generation), current_refs) {
        return Ok(());
    }
    // Sidecar / published revision first, then the caller marks the job done.
    publish_vectors(
        kb,
        &job.generation,
        &job.object_id,
        &job.revision,
        object.project.as_deref(),
        &embeddings,
        &chunks,
    )?;
    jobs.publish(&job.object_id, &job.generation, &job.revision)?;
    Ok(())
}

fn run_maintenance(kb: &Kb, jobs: &Jobs, job: &Job, assets_dir: &Path) -> Result<()> {
    if job.revision == "tombstone" {
        jobs.unpublish(&job.object_id, &job.generation)?;
        unpublish_vectors(kb, &job.generation, &job.object_id)?;
        return Ok(());
    }
    if job.revision == "migrate" {
        return try_switch_in(kb, jobs, &job.generation, assets_dir);
    }
    let desired: std::collections::BTreeSet<_> =
        desired(kb)?.into_iter().map(|object| object.id).collect();
    for (object_id, _) in jobs.published_ids(&job.generation)? {
        if !desired.contains(&object_id) {
            jobs.unpublish(&object_id, &job.generation)?;
            unpublish_vectors(kb, &job.generation, &object_id)?;
        }
    }
    Ok(())
}

/// Drain using an explicit assets directory. Tests use this so missing-asset
/// checks do not mutate process-wide `PITH_E5_ASSETS`.
pub fn drain_jobs_in(kb: &Kb, limit: usize, assets_dir: &Path) -> Result<usize> {
    jobs::reconcile(kb)?;
    let mut jobs = Jobs::open(kb)?;
    if jobs.closed()? {
        return Ok(0);
    }
    let encoder = verified_encoder(assets_dir);
    let mut ran = 0;
    for _ in 0..limit {
        let now = jobs::now_secs();
        let kinds: &[&str] = if encoder.is_some() {
            &[KIND_EMBED, KIND_MAINTENANCE]
        } else {
            &[KIND_MAINTENANCE]
        };
        let Some(job) = jobs.claim_kinds(now, kinds)? else {
            break;
        };
        let result = match job.kind.as_str() {
            KIND_EMBED => {
                let Some(encoder) = encoder.as_ref() else {
                    jobs.retry_later(&job, now)?;
                    ran += 1;
                    continue;
                };
                run_embed(kb, &jobs, &job, encoder.as_ref())
            }
            KIND_MAINTENANCE => run_maintenance(kb, &jobs, &job, assets_dir),
            _ => {
                jobs.retry_later(&job, now)?;
                ran += 1;
                continue;
            }
        };
        match result {
            Ok(()) => jobs.mark_done(&job)?,
            Err(_) => jobs.retry_later(&job, now)?,
        }
        ran += 1;
    }
    Ok(ran)
}

pub fn drain_jobs(kb: &Kb, limit: usize) -> Result<usize> {
    drain_jobs_in(kb, limit, &assets::cache_dir())
}

pub fn begin_migration(kb: &Kb, generation: &str) -> Result<()> {
    let jobs = Jobs::open(kb)?;
    jobs.set_meta("building_generation", generation)?;
    #[cfg(feature = "semantic")]
    {
        use super::{GenerationSpec, VectorReader};
        let mut reader = if super::sidecar_path(kb).exists() {
            VectorReader::open(kb).or_else(|_| VectorReader::create(kb))?
        } else {
            VectorReader::create(kb)?
        };
        reader.ensure_generation(&GenerationSpec {
            id: generation.into(),
            model: generation.into(),
            tokenizer: "e5-small".into(),
            prep: "e5-prefix-v1".into(),
        })?;
    }
    jobs::reconcile(kb)
}

fn sidecar_covers(kb: &Kb, generation: &str, desired: &[DesiredObject]) -> Result<()> {
    #[cfg(feature = "semantic")]
    {
        if !super::sidecar_path(kb).exists() {
            bail!("generation {generation} has no sidecar coverage");
        }
        let reader = super::VectorReader::open(kb)?;
        for object in desired {
            let stored = reader.object_revision(generation, &object.id)?;
            if stored.as_deref() != Some(object.revision.as_str()) {
                bail!(
                    "generation {generation} is missing sidecar coverage for {}",
                    object.id
                );
            }
        }
        Ok(())
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = (kb, generation, desired);
        Ok(())
    }
}

fn sample_queries_hit(
    kb: &Kb,
    generation: &str,
    desired: &[DesiredObject],
    assets_dir: &Path,
) -> Result<()> {
    #[cfg(feature = "semantic")]
    {
        let limit = desired.len().saturating_mul(4).max(8);
        let samples = desired.iter().take(3);
        for object in samples {
            let hits =
                nearest_checked_in(kb, &object.text, None, limit, Some(generation), assets_dir)?;
            if !hits
                .iter()
                .any(|hit| hit.0.starts_with(&object.id) || hit.0.contains(&object.id))
            {
                bail!(
                    "sample query for {} missed the replacement generation",
                    object.id
                );
            }
        }
        Ok(())
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = (kb, generation, desired, assets_dir);
        Ok(())
    }
}

pub fn try_switch(kb: &Kb, jobs: &Jobs, generation: &str) -> Result<()> {
    try_switch_in(kb, jobs, generation, &assets::cache_dir())
}

fn try_switch_in(kb: &Kb, jobs: &Jobs, generation: &str, assets_dir: &Path) -> Result<()> {
    if jobs.closed()? {
        bail!("knowledge base is closed");
    }
    let desired = desired(kb)?;
    for object in &desired {
        let published = jobs.published_revision(&object.id, generation)?;
        if published.as_deref() != Some(object.revision.as_str()) {
            bail!(
                "generation {generation} is missing coverage for {}",
                object.id
            );
        }
    }
    sidecar_covers(kb, generation, &desired)?;
    sample_queries_hit(kb, generation, &desired, assets_dir)?;
    jobs.set_active_generation(generation)?;
    jobs.set_meta("building_generation", "")?;
    #[cfg(feature = "semantic")]
    {
        if super::sidecar_path(kb).exists() {
            if let Ok(mut reader) = super::VectorReader::open(kb) {
                reader.set_active(generation)?;
            }
        }
    }
    Ok(())
}

pub fn switch_if_ready(kb: &Kb) -> Result<bool> {
    let jobs = Jobs::open(kb)?;
    let Some(building) = jobs.meta("building_generation")? else {
        return Ok(false);
    };
    if building.is_empty() {
        return Ok(false);
    }
    match try_switch(kb, &jobs, &building) {
        Ok(()) => Ok(true),
        Err(_) => Ok(false),
    }
}

/// Recheck revision and generation at retrieval. A score never authorizes identity.
pub fn nearest_checked(
    kb: &Kb,
    query: &str,
    project: Option<&str>,
    limit: usize,
    generation: Option<&str>,
) -> Result<Vec<(String, f32)>> {
    nearest_checked_in(kb, query, project, limit, generation, &assets::cache_dir())
}

fn nearest_checked_in(
    kb: &Kb,
    query: &str,
    project: Option<&str>,
    limit: usize,
    generation: Option<&str>,
    assets_dir: &Path,
) -> Result<Vec<(String, f32)>> {
    let jobs = Jobs::open(kb)?;
    if jobs.closed()? || assets::embeddings_disabled() {
        return Ok(Vec::new());
    }
    let active = generation
        .map(str::to_string)
        .unwrap_or(jobs.active_generation()?);
    #[cfg(feature = "semantic")]
    {
        if !super::sidecar_path(kb).exists() {
            return Ok(Vec::new());
        }
        let Some(encoder) = verified_encoder(assets_dir) else {
            return Ok(Vec::new());
        };
        let reader = match super::VectorReader::open(kb) {
            Ok(reader) => reader,
            Err(_) => return Ok(Vec::new()),
        };
        let q = super::encode_queries(encoder.as_ref(), &[query.to_string()])?
            .pop()
            .unwrap_or_default();
        let raw = reader.nearest(&active, &q, project, limit.saturating_mul(4).max(limit))?;
        let mut kept = Vec::new();
        for (passage, score) in raw {
            let object_id = passage.split('#').next().unwrap_or(&passage);
            let stored_rev = reader
                .object_revision(&active, object_id)
                .ok()
                .flatten()
                .unwrap_or_default();
            let current = current_pair(kb, &jobs, object_id, &active)?;
            let current_refs = current
                .as_ref()
                .map(|(revision, generation)| (revision.as_str(), generation.as_str()));
            let summary_ok =
                crate::semantic::vectors::keep_summary_hit(kb, object_id, stored_rev.as_str());
            if summary_ok
                && (crate::summaries::is_summary_id(object_id)
                    || jobs::publishable((stored_rev.as_str(), active.as_str()), current_refs))
            {
                kept.push((passage, score));
            }
            if kept.len() >= limit {
                break;
            }
        }
        return Ok(kept);
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = (query, project, limit, active, assets_dir);
        Ok(Vec::new())
    }
}

pub fn published_revision(kb: &Kb, object_id: &str) -> Result<Option<String>> {
    let jobs = Jobs::open(kb)?;
    let generation = jobs.active_generation()?;
    jobs.published_revision(object_id, &generation)
}
