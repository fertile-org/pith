//! The background filer: queue, batching, one batch through the model and
//! the code gate, then state, views, index and a git commit.

use crate::assertions::AssertionBody;
use crate::config::Config;
use crate::entities::Registry;
use crate::extract::{self, BatchContext, ExtractOutput};
use crate::git::{self, CommitOutcome};
use crate::ids::{new_batch_id, BatchId, NoteId};
use crate::inbox::{self, Note};
use crate::investigation::{
    budget_open, can_commit, loop_complete, run_json, snapshot_revision, Budget, Clock, LoopError,
    LoopRequest, LoopResult, Purpose, RequestShape, Session, SystemClock,
};
use crate::kb::Kb;
use crate::llm::{JsonRequest, Model, ModelError};
use crate::memory::Memory;
use crate::records::{CorrectionSource, FiledLine, Outcome, Record, Status};
use crate::store::{self, Knowledge};
use crate::validate::{validate_for_device, Validated};
use crate::{index, state, views};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Duration, FixedOffset};
use fs4::{FileExt, TryLockError};
use std::collections::{BTreeSet, HashSet};
use std::fs::{File, OpenOptions};
use std::sync::atomic::AtomicBool;

/// Wait before a note that failed `n` times in a row is tried again.
const BACKOFF_SECS: [i64; 3] = [60, 600, 3600];
const POLL_SECS: u64 = 2;

#[derive(Debug, Clone, PartialEq)]
pub struct BatchReport {
    pub batch: BatchId,
    pub filed: usize,
    pub no_facts: usize,
    pub failed: Vec<(NoteId, String)>,
    pub unconfirmed: usize,
    pub commit: CommitOutcome,
}

fn is_failed(l: &FiledLine) -> bool {
    matches!(l.outcome, Outcome::Failed { .. })
}

/// This device's notes that no complete batch has filed, back-off ignored.
pub fn pending(kb: &Kb, k: &Knowledge, notes: &[Note]) -> Vec<Note> {
    let done: HashSet<&NoteId> = k.filed.iter().filter(|l| !is_failed(l)).map(|l| &l.note).collect();
    notes.iter().filter(|n| n.device == kb.device && !done.contains(&n.id)).cloned().collect()
}

/// Pending notes with their latest failure reason, for status output.
pub fn failed_reasons(k: &Knowledge, pending: &[Note]) -> Vec<(NoteId, String)> {
    pending
        .iter()
        .filter_map(|n| {
            let last = k.filed.iter().filter(|l| l.note == n.id).max_by_key(|l| l.at)?;
            match &last.outcome {
                Outcome::Failed { reason, .. } => Some((n.id.clone(), reason.clone())),
                _ => None,
            }
        })
        .collect()
}

/// One pending note whose latest complete outcome is a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedDetail {
    pub note: NoteId,
    pub reason: String,
    pub attempts: u32,
    pub failed_at: DateTime<FixedOffset>,
    pub next_retry_at: DateTime<FixedOffset>,
}

/// Same ladder index as [`unfiled`]: count of failed FiledLines, capped at 3.
fn backoff_secs_for_fail_count(fail_count: usize) -> i64 {
    BACKOFF_SECS[fail_count.min(3).max(1) - 1]
}

/// Pending notes with failure reason, fail count, and next retry time
/// (same count-based 1m / 10m / 1h ladder as [`unfiled`]).
pub fn failed_details(k: &Knowledge, pending: &[Note], _now: DateTime<FixedOffset>) -> Vec<FailedDetail> {
    pending
        .iter()
        .filter_map(|n| {
            let fails: Vec<&FiledLine> = k.filed.iter().filter(|l| l.note == n.id && is_failed(l)).collect();
            let last = fails.iter().max_by_key(|l| l.at)?;
            let Outcome::Failed { reason, .. } = &last.outcome else {
                return None;
            };
            let fail_count = fails.len();
            let failed_at = last.at;
            let next_retry_at = failed_at + Duration::seconds(backoff_secs_for_fail_count(fail_count));
            Some(FailedDetail {
                note: n.id.clone(),
                reason: reason.clone(),
                attempts: fail_count as u32,
                failed_at,
                next_retry_at,
            })
        })
        .collect()
}

/// Pending notes whose back-off, if any, has expired at `now`.
pub fn unfiled(kb: &Kb, k: &Knowledge, notes: &[Note], now: DateTime<FixedOffset>) -> Vec<Note> {
    pending(kb, k, notes)
        .into_iter()
        .filter(|n| {
            let fails: Vec<&FiledLine> = k.filed.iter().filter(|l| l.note == n.id && is_failed(l)).collect();
            match fails.iter().map(|l| l.at).max() {
                None => true,
                Some(last) => now >= last + Duration::seconds(BACKOFF_SECS[fails.len().min(3) - 1]),
            }
        })
        .collect()
}

/// A batch when the oldest note has waited out the window or enough wait.
pub fn ready_batch(unfiled: &[Note], now: DateTime<FixedOffset>, cfg: &Config) -> Option<Vec<Note>> {
    let mut sorted = unfiled.to_vec();
    sorted.sort_by(|a, b| a.captured_at.cmp(&b.captured_at).then_with(|| a.id.cmp(&b.id)));
    let oldest = sorted.first()?;
    let waited = now - oldest.captured_at >= Duration::seconds(cfg.batch_window_secs as i64);
    if !waited && sorted.len() < cfg.batch_max {
        return None;
    }
    sorted.truncate(cfg.batch_max.max(1));
    Some(sorted)
}

/// The extraction request with the reasons a previous answer was rejected.
pub fn retry_request(ctx: &BatchContext, reasons: &[(NoteId, String)]) -> JsonRequest {
    let mut req = extract::request(ctx);
    req.user.push_str("\n\nYour previous answer was rejected for these notes:\n");
    for (note, why) in reasons {
        req.user.push_str(&format!("- {note}: {why}\n"));
    }
    req.user.push_str("Answer again for these notes only. Every quote must be copied exactly from the note.");
    req
}

fn ask(model: &dyn Model, req: &JsonRequest) -> Result<ExtractOutput, ModelError> {
    let v = model.complete_json(req)?;
    serde_json::from_value(v).map_err(|e| ModelError::BadOutput(format!("unexpected JSON shape: {e}")))
}

/// Keep the first entry for each note.
fn first_entries(mut out: ExtractOutput) -> ExtractOutput {
    let mut seen = HashSet::new();
    out.notes.retain(|n| seen.insert(n.note.clone()));
    out
}

fn kept(v: &Validated, note: &NoteId) -> usize {
    v.records
        .iter()
        .filter(|r| match r {
            Record::Fact(f) => &f.note == note,
            Record::Correction(c) => matches!(&c.source, CorrectionSource::Model { note: n, .. } if n == note),
        })
        .count()
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").chars().take(72).collect()
}

/// Exclusive, blocking lock serialising everything that writes facts or
/// derived files. Held until the returned file is dropped.
pub(crate) fn write_lock(kb: &Kb) -> Result<File> {
    crate::knowledge_format::check(&kb.root)?;
    std::fs::create_dir_all(kb.pith_dir())?;
    let path = kb.pith_dir().join("write.lock");
    let f = OpenOptions::new().create(true).truncate(false).write(true).open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    FileExt::lock(&f).with_context(|| format!("locking {}", path.display()))?;
    crate::knowledge_format::check(&kb.root)?;
    Ok(f)
}

pub fn file_batch(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    batch: &[Note],
    now: DateTime<FixedOffset>,
) -> Result<BatchReport> {
    file_batch_with(kb, model, cfg, batch, now, InferKind::Direct)
}

/// JSON investigation filing. Production [`file_batch`] stays on direct mode.
pub fn file_batch_json(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    batch: &[Note],
    now: DateTime<FixedOffset>,
) -> Result<BatchReport> {
    if !model.enforces_deadline() {
        return file_batch(kb, model, cfg, batch, now);
    }
    let clock = SystemClock;
    let cancel = AtomicBool::new(false);
    file_batch_json_with(kb, model, cfg, batch, now, &clock, &cancel)
}

/// JSON filing with an injected clock, for deadline tests.
pub fn file_batch_json_with(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    batch: &[Note],
    now: DateTime<FixedOffset>,
    clock: &dyn Clock,
    cancel: &AtomicBool,
) -> Result<BatchReport> {
    if !model.enforces_deadline() {
        return file_batch(kb, model, cfg, batch, now);
    }
    if batch.is_empty() {
        bail!("nothing to file");
    }
    let plan = {
        let _lock = write_lock(kb)?;
        snapshot_plan(kb, cfg, batch)?
    };
    let Some(plan) = plan else {
        return Ok(nothing_done());
    };
    let user = extract::request(&plan.ctx).user;
    let mut budget = Budget::start(RequestShape::MissingSupport, &user, None, clock.now());
    file_plan(
        kb,
        model,
        cfg,
        plan,
        now,
        InferKind::Json,
        Some(JsonBudget {
            budget: &mut budget,
            clock,
            cancel,
            shape: RequestShape::MissingSupport,
        }),
    )
}

#[derive(Clone, Copy)]
enum InferKind {
    Direct,
    Json,
}

struct FilingPlan {
    batch: Vec<Note>,
    digest: String,
    decisions: BTreeSet<String>,
    ctx: BatchContext,
}

enum InferOutcome {
    Proposal(ExtractOutput),
    Incomplete(String),
    Model(ModelError),
}

fn file_batch_with(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    batch: &[Note],
    now: DateTime<FixedOffset>,
    kind: InferKind,
) -> Result<BatchReport> {
    if batch.is_empty() {
        bail!("nothing to file");
    }
    let plan = {
        let _lock = write_lock(kb)?;
        snapshot_plan(kb, cfg, batch)?
    };
    let Some(plan) = plan else {
        return Ok(nothing_done());
    };
    file_plan(kb, model, cfg, plan, now, kind, None)
}

fn nothing_done() -> BatchReport {
    BatchReport {
        batch: new_batch_id(),
        filed: 0,
        no_facts: 0,
        failed: Vec::new(),
        unconfirmed: 0,
        commit: CommitOutcome::NothingToCommit,
    }
}

fn prior_decisions(k: &Knowledge) -> BTreeSet<String> {
    k.assertions
        .iter()
        .filter(|a| matches!(a.body, AssertionBody::Decision { .. }))
        .map(|a| a.id.to_string())
        .collect()
}

fn canonical_match(planned: &Note, current: &[Note]) -> Option<Note> {
    current
        .iter()
        .find(|note| note.id == planned.id && note.text.as_bytes() == planned.text.as_bytes())
        .cloned()
}

fn already_complete(k: &Knowledge, note: &NoteId) -> bool {
    k.filed
        .iter()
        .any(|line| line.note == *note && !is_failed(line))
}

fn waiting_notes(k: &Knowledge, notes: &[Note], planned: &[Note]) -> Vec<Note> {
    planned
        .iter()
        .filter_map(|note| canonical_match(note, notes))
        .filter(|note| !already_complete(k, &note.id))
        .collect()
}

fn snapshot_plan(kb: &Kb, cfg: &Config, batch: &[Note]) -> Result<Option<FilingPlan>> {
    let m = Memory::shared(kb)?;
    let waiting = waiting_notes(&m.k, &m.notes, batch);
    if waiting.is_empty() {
        return Ok(None);
    }
    let (ctx, _) = m.filing_search(kb, &waiting, cfg)?;
    Ok(Some(FilingPlan {
        digest: snapshot_revision(&m),
        decisions: prior_decisions(&m.k),
        batch: waiting,
        ctx,
    }))
}

fn retain_waiting(mut out: ExtractOutput, waiting: &[Note]) -> ExtractOutput {
    out.notes
        .retain(|entry| waiting.iter().any(|note| note.id == entry.note));
    first_entries(out)
}

fn infer_direct(model: &dyn Model, req: &JsonRequest) -> InferOutcome {
    match ask(model, req) {
        Ok(out) => InferOutcome::Proposal(first_entries(out)),
        Err(err) => InferOutcome::Model(err),
    }
}

fn project_grant(project: Option<String>) -> Option<BTreeSet<String>> {
    project.map(|id| BTreeSet::from([id]))
}

fn infer_json(
    kb: &Kb,
    model: &dyn Model,
    memory: &Memory,
    batch: &[Note],
    req: &JsonRequest,
    budget: &mut Budget,
    clock: &dyn Clock,
    cancel: &AtomicBool,
    shape: RequestShape,
) -> InferOutcome {
    if !budget_open(budget, clock) {
        return InferOutcome::Incomplete("investigation budget expired".into());
    }
    let mut session = Session::new(
        kb.clone(),
        None,
        project_grant(crate::memory::filing_project(memory, batch)),
        snapshot_revision(memory),
    );
    let request = LoopRequest {
        purpose: Purpose::Filing,
        system: req.system.clone(),
        user: req.user.clone(),
        shape,
        temporal: memory.k.scoped_identity,
        context_window: None,
    };
    match run_json(
        model,
        kb,
        memory,
        &mut session,
        &request,
        budget,
        clock,
        cancel,
    ) {
        Ok(result) if loop_complete(&result) => match result {
            LoopResult::Proposal(proposal) => InferOutcome::Proposal(first_entries(proposal)),
            other => InferOutcome::Incomplete(format!("unexpected loop result: {other:?}")),
        },
        Ok(LoopResult::Incomplete { reason }) => InferOutcome::Incomplete(reason),
        Ok(_) => InferOutcome::Incomplete("investigation did not finish".into()),
        Err(LoopError::DirectRequired) => infer_direct(model, req),
        Err(err) => InferOutcome::Incomplete(err.to_string()),
    }
}

fn infer_once(
    kb: &Kb,
    model: &dyn Model,
    memory: &Memory,
    batch: &[Note],
    req: &JsonRequest,
    kind: InferKind,
    json: Option<&mut JsonBudget<'_>>,
) -> InferOutcome {
    match (kind, json) {
        (InferKind::Json, Some(state)) => infer_json(
            kb,
            model,
            memory,
            batch,
            req,
            state.budget,
            state.clock,
            state.cancel,
            state.shape,
        ),
        _ => infer_direct(model, req),
    }
}

struct JsonBudget<'a> {
    budget: &'a mut Budget,
    clock: &'a dyn Clock,
    cancel: &'a AtomicBool,
    shape: RequestShape,
}

fn file_plan(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    mut plan: FilingPlan,
    now: DateTime<FixedOffset>,
    kind: InferKind,
    mut json: Option<JsonBudget<'_>>,
) -> Result<BatchReport> {
    let mut stale_retries = 0;
    loop {
        let memory = Memory::load(kb)?;
        let req = extract::request(&plan.ctx);
        let outcome = infer_once(kb, model, &memory, &plan.batch, &req, kind, json.as_mut());
        let complete = matches!(outcome, InferOutcome::Proposal(_));

        let _lock = write_lock(kb)?;
        let current = Memory::shared(kb)?;
        let waiting = waiting_notes(&current.k, &current.notes, &plan.batch);
        let current_digest = snapshot_revision(&current);
        let decisions_hold = prior_decisions(&current.k) == plan.decisions;
        let still_waiting = !waiting.is_empty();
        if !still_waiting {
            return Ok(nothing_done());
        }
        let budget_ok = json
            .as_ref()
            .is_none_or(|state| budget_open(state.budget, state.clock));
        if !can_commit(
            &plan.digest,
            &current_digest,
            complete && budget_ok,
            still_waiting,
        ) || !decisions_hold
            || waiting.len() != plan.batch.len()
        {
            drop(_lock);
            if stale_retries == 0 && still_waiting {
                stale_retries += 1;
                let refreshed = {
                    let _lock = write_lock(kb)?;
                    snapshot_plan(kb, cfg, &waiting)?
                };
                let Some(next) = refreshed else {
                    return Ok(nothing_done());
                };
                plan = next;
                continue;
            }
            if !complete || !budget_ok {
                let reason = match &outcome {
                    InferOutcome::Incomplete(reason) => reason.clone(),
                    InferOutcome::Model(err) => err.to_string(),
                    InferOutcome::Proposal(_) => "investigation budget expired".into(),
                };
                let _lock = write_lock(kb)?;
                return record_pending_failure(kb, &waiting, now, &reason, 1);
            }
            return Ok(nothing_done());
        }

        match outcome {
            InferOutcome::Model(err) => {
                return record_pending_failure(kb, &waiting, now, &err.to_string(), 1);
            }
            InferOutcome::Incomplete(reason) => {
                return record_pending_failure(kb, &waiting, now, &reason, 1);
            }
            InferOutcome::Proposal(first) => {
                return commit_proposal(
                    kb,
                    model,
                    cfg,
                    &current,
                    waiting,
                    retain_waiting(first, &plan.batch),
                    now,
                    kind,
                    json.as_mut(),
                    plan.digest.clone(),
                    plan.decisions.clone(),
                    _lock,
                );
            }
        }
    }
}

fn record_pending_failure(
    kb: &Kb,
    waiting: &[Note],
    now: DateTime<FixedOffset>,
    reason: &str,
    attempts: u32,
) -> Result<BatchReport> {
    let current = Memory::shared(kb)?;
    let waiting = waiting_notes(&current.k, &current.notes, waiting);
    if waiting.is_empty() {
        return Ok(nothing_done());
    }
    let id = new_batch_id();
    let filed: Vec<FiledLine> = waiting
        .iter()
        .map(|n| FiledLine {
            note: n.id.clone(),
            batch: id.clone(),
            outcome: Outcome::Failed {
                reason: reason.to_string(),
                attempts,
            },
            at: now,
        })
        .collect();
    store::append_batch(kb, &id, &[], &[], &filed, now)?;
    let failed = waiting
        .iter()
        .map(|n| (n.id.clone(), reason.to_string()))
        .collect();
    finish(kb, &current, &waiting, id, 0, 0, failed, 0)
}

#[allow(clippy::too_many_arguments)]
fn commit_proposal(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    before: &Memory,
    batch: Vec<Note>,
    first: ExtractOutput,
    now: DateTime<FixedOffset>,
    kind: InferKind,
    json: Option<&mut JsonBudget<'_>>,
    planned: String,
    decisions: BTreeSet<String>,
    _lock: File,
) -> Result<BatchReport> {
    // Validation runs only under the final lease, against the reloaded snapshot.
    let (ctx, _) = before.filing_search(kb, &batch, cfg)?;
    let id = new_batch_id();
    let by = model.label();
    let v1 = validate_for_device(
        first,
        &ctx,
        &before.reg,
        &before.st,
        &by,
        &id,
        now,
        Some(&kb.device),
    );

    let needs_retry: Vec<Note> = batch
        .iter()
        .filter(|n| kept(&v1, &n.id) == 0 && !v1.no_facts.contains(&n.id))
        .cloned()
        .collect();
    let mut records = v1.records.clone();
    let mut entities = v1.entities.clone();
    let mut retry_failure: Option<String> = None;
    let mut v2 = Validated::default();
    if !needs_retry.is_empty() {
        let reasons: Vec<(NoteId, String)> = needs_retry
            .iter()
            .flat_map(|n| {
                let why: Vec<(NoteId, String)> = v1
                    .rejected
                    .iter()
                    .filter(|(r, _)| *r == n.id)
                    .cloned()
                    .collect();
                if why.is_empty() {
                    vec![(
                        n.id.clone(),
                        "no usable facts in the answer for this note".to_string(),
                    )]
                } else {
                    why
                }
            })
            .collect();
        let (ctx2, _) = before.filing_search(kb, &needs_retry, cfg)?;
        let retry_req = retry_request(&ctx2, &reasons);
        drop(_lock);
        let repair_memory = Memory::load(kb)?;
        let repair = infer_once(
            kb,
            model,
            &repair_memory,
            &batch,
            &retry_req,
            kind,
            json,
        );
        let _lock = write_lock(kb)?;
        let current = Memory::shared(kb)?;
        let waiting = waiting_notes(&current.k, &current.notes, &batch);
        if waiting.is_empty() {
            return Ok(nothing_done());
        }
        let repair_complete = matches!(repair, InferOutcome::Proposal(_));
        if !can_commit(
            &planned,
            &snapshot_revision(&current),
            true,
            !waiting.is_empty(),
        ) || prior_decisions(&current.k) != decisions
        {
            return Ok(nothing_done());
        }
        match repair {
            InferOutcome::Proposal(out) if repair_complete => {
                let (ctx_now, _) = current.filing_search(kb, &waiting, cfg)?;
                v2 = validate_for_device(
                    retain_waiting(out, &waiting),
                    &ctx_now,
                    &current.reg,
                    &current.st,
                    &by,
                    &id,
                    now,
                    Some(&kb.device),
                );
                records.extend(v2.records.iter().cloned());
                for e in &v2.entities {
                    if !entities.iter().any(|x| x.op == e.op) {
                        entities.push(e.clone());
                    }
                }
            }
            InferOutcome::Proposal(_) => {}
            InferOutcome::Model(err) => {
                retry_failure = Some(err.to_string());
            }
            InferOutcome::Incomplete(err) => {
                retry_failure = Some(err);
            }
        }
        return write_validated(
            kb,
            &current,
            &waiting,
            id,
            now,
            v1,
            v2,
            records,
            entities,
            retry_failure,
        );
    }

    write_validated(
        kb,
        before,
        &batch,
        id,
        now,
        v1,
        v2,
        records,
        entities,
        retry_failure,
    )
}

#[allow(clippy::too_many_arguments)]
fn write_validated(
    kb: &Kb,
    m: &Memory,
    batch: &[Note],
    id: BatchId,
    now: DateTime<FixedOffset>,
    v1: Validated,
    v2: Validated,
    records: Vec<Record>,
    entities: Vec<crate::entities::EntityRecord>,
    retry_failure: Option<String>,
) -> Result<BatchReport> {
    let line = |note: &Note, outcome: Outcome| FiledLine {
        note: note.id.clone(),
        batch: id.clone(),
        outcome,
        at: now,
    };
    let (mut filed_n, mut no_facts_n) = (0, 0);
    let mut failed: Vec<(NoteId, String)> = Vec::new();
    let mut lines = Vec::new();
    for n in batch {
        let outcome = if kept(&v1, &n.id) + kept(&v2, &n.id) > 0 {
            filed_n += 1;
            Outcome::Filed
        } else if v1.no_facts.contains(&n.id) || v2.no_facts.contains(&n.id) {
            no_facts_n += 1;
            Outcome::NoFacts
        } else {
            let mut reasons: Vec<String> = Vec::new();
            for (_, r) in v2.rejected.iter().filter(|(r, _)| *r == n.id) {
                if !reasons.contains(r) {
                    reasons.push(r.clone());
                }
            }
            if reasons.is_empty() {
                for (_, r) in v1.rejected.iter().filter(|(r, _)| *r == n.id) {
                    if !reasons.contains(r) {
                        reasons.push(r.clone());
                    }
                }
            }
            if reasons.is_empty() {
                reasons.push(
                    retry_failure
                        .clone()
                        .unwrap_or_else(|| "no usable facts in the model's answer".into()),
                );
            }
            let reason = reasons.join("; ");
            failed.push((n.id.clone(), reason.clone()));
            Outcome::Failed {
                reason,
                attempts: 2,
            }
        };
        lines.push(line(n, outcome));
    }
    let unconfirmed = records
        .iter()
        .filter(|r| matches!(r, Record::Fact(f) if f.status == Status::Unconfirmed))
        .count();
    let mut assertions = v1.assertions;
    assertions.extend(v2.assertions);
    if m.k.scoped_identity {
        assertions.extend(crate::feedback::filing_proposals(
            &m.k,
            &m.notes,
            batch,
            &lines,
            &id,
            &records,
            &entities,
            &assertions,
            now,
            &kb.device,
        ));
    }
    store::append_batch_with_assertions(kb, &id, &records, &entities, &lines, &assertions, now)?;
    finish(kb, m, batch, id, filed_n, no_facts_n, failed, unconfirmed)
}

fn finish(
    kb: &Kb,
    before: &crate::memory::Memory,
    batch: &[Note],
    id: BatchId,
    filed: usize,
    no_facts: usize,
    failed: Vec<(NoteId, String)>,
    unconfirmed: usize,
) -> Result<BatchReport> {
    let mut message = format!("pith: file {} notes\n", batch.len());
    message.push('\n');
    for n in batch {
        message.push_str(&format!("- {}\n", first_line(&n.text)));
    }
    let commit = after_filing_locked(kb, before, message.trim_end())?;
    Ok(BatchReport { batch: id, filed, no_facts, failed, unconfirmed, commit })
}

/// Recompute state from the facts, then rewrite the views and the index.
pub fn rebuild(kb: &Kb) -> Result<()> {
    let _lock = write_lock(kb)?;
    rebuild_locked(kb)
}

fn rebuild_locked(kb: &Kb) -> Result<()> {
    let notes = inbox::read_all(kb)?;
    let k = store::load_with_notes(kb, &notes)?;
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    views::write_all_from(kb, &st, &reg, &notes, &k)?;
    index::rebuild(kb, &k, &notes, &st)?;
    let _ = crate::jobs::reconcile(kb);
    let _ = crate::jobs::complete_state(kb);
    Ok(())
}

/// After any write to the facts: refresh derived files, then commit. A git
/// problem never fails the write; the files are the truth.
pub fn after_write(kb: &Kb, message: &str) -> Result<CommitOutcome> {
    let _lock = write_lock(kb)?;
    after_write_locked(kb, message)
}

pub(crate) fn after_write_locked(kb: &Kb, message: &str) -> Result<CommitOutcome> {
    let m = crate::memory::Memory::shared(kb)?;
    index::refresh_locked(kb, &m.k, &m.notes, &m.st)?;
    let commit = write_views_and_commit(kb, &m, message)?;
    let _ = crate::jobs::reconcile(kb);
    let _ = crate::jobs::complete_state(kb);
    Ok(commit)
}

fn after_filing_locked(kb: &Kb, before: &crate::memory::Memory, message: &str) -> Result<CommitOutcome> {
    let m = crate::memory::Memory::shared(kb)?;
    if index::append_locked(kb, before, &m)?.is_none() {
        index::refresh_locked(kb, &m.k, &m.notes, &m.st)?;
    }
    let commit = write_views_and_commit(kb, &m, message)?;
    let _ = crate::jobs::reconcile(kb);
    let _ = crate::jobs::complete_state(kb);
    Ok(commit)
}

fn write_views_and_commit(kb: &Kb, m: &crate::memory::Memory, message: &str) -> Result<CommitOutcome> {
    views::write_all_from(kb, &m.st, &m.reg, &m.notes, &m.k)?;
    Ok(git::commit(&kb.root, message).unwrap_or_else(|e| CommitOutcome::Skipped(format!("{e:#}"))))
}

/// File one batch if one is ready (`force` ignores the window).
pub fn run_once(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    force: bool,
    now: DateTime<FixedOffset>,
) -> Result<Option<BatchReport>> {
    let batch = {
        let _lock = write_lock(kb)?;
        let notes = inbox::read_all(kb)?;
        let k = store::load_with_notes(kb, &notes)?;
        let waiting = unfiled(kb, &k, &notes, now);
        // A note that already failed is filed on its own, so one poison note cannot
        // keep failing the notes that arrived with it.
        let has_failed = |n: &Note| k.filed.iter().any(|l| l.note == n.id && is_failed(l));
        let (retries, waiting): (Vec<Note>, Vec<Note>) =
            waiting.into_iter().partition(|n| has_failed(n));
        let batch = if force {
            let mut b = waiting;
            b.truncate(cfg.batch_max.max(1));
            (!b.is_empty()).then_some(b)
        } else {
            ready_batch(&waiting, now, cfg)
        };
        batch.or_else(|| {
            retries
                .into_iter()
                .min_by(|a, b| {
                    a.captured_at
                        .cmp(&b.captured_at)
                        .then_with(|| a.id.cmp(&b.id))
                })
                .map(|n| vec![n])
        })
    };
    let Some(batch) = batch else {
        return Ok(None);
    };
    let report = file_batch(kb, model, cfg, &batch, now)?;
    if report.filed == 0 && report.no_facts == 0 && report.failed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(report))
    }
}

/// Hold `.pith/worker.lock` for as long as the returned file lives.
pub fn acquire_worker_lock(kb: &Kb) -> Result<File> {
    crate::knowledge_format::check(&kb.root)?;
    std::fs::create_dir_all(kb.pith_dir())?;
    let path = kb.pith_dir().join("worker.lock");
    let f = OpenOptions::new().create(true).truncate(false).write(true).open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match FileExt::try_lock(&f) {
        Ok(()) => Ok(f),
        Err(TryLockError::WouldBlock) => bail!("a worker is already running for {}", kb.root.display()),
        Err(TryLockError::Error(e)) => Err(e).with_context(|| format!("locking {}", path.display())),
    }
}

/// Seconds to wait after another consecutive error: 2, 4, 8 … capped at 5 minutes.
pub fn next_error_backoff(current: u64) -> u64 {
    (current.max(POLL_SECS / 2) * 2).min(300)
}

/// Poll the inbox every two seconds and file what is ready. Never returns
/// unless another worker holds the lock.
pub fn run_worker(kb: &Kb, model: &dyn Model, cfg: &Config) -> Result<()> {
    let _lock = acquire_worker_lock(kb)?;
    let mut backoff = 0;
    loop {
        match run_once(kb, model, cfg, false, chrono::Local::now().fixed_offset()) {
            Ok(Some(r)) => {
                backoff = 0;
                println!(
                "filed {} notes, {} without facts, {} failed ({:?})",
                r.filed,
                r.no_facts,
                r.failed.len(),
                r.commit
                );
                let _ = crate::jobs::drain(kb, 8);
            }
            Ok(None) => {
                backoff = 0;
                let _ = crate::jobs::after_sync(kb);
            }
            Err(e) => {
                eprintln!("pith worker: {e:#}");
                backoff = next_error_backoff(backoff);
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(backoff.max(POLL_SECS)));
    }
}

/// Same loop as [`run_worker`], but reloads config and the connector each poll
/// so onboarding and Settings take effect without restarting Pith.
pub fn run_worker_live(kb: &Kb) -> Result<()> {
    let _lock = acquire_worker_lock(kb)?;
    let mut backoff = 0;
    loop {
        match Config::load_from(&Config::path()).and_then(|cfg| {
            let model = crate::llm::model_from_config(&cfg)?;
            Ok((model, cfg))
        }) {
            Ok((model, cfg)) => match run_once(kb, model.as_ref(), &cfg, false, chrono::Local::now().fixed_offset()) {
                Ok(Some(r)) => {
                    backoff = 0;
                    println!(
                    "filed {} notes, {} without facts, {} failed ({:?})",
                    r.filed,
                    r.no_facts,
                    r.failed.len(),
                    r.commit
                    );
                    let _ = crate::jobs::drain(kb, 8);
                }
                Ok(None) => {
                    backoff = 0;
                    let _ = crate::jobs::after_sync(kb);
                }
                Err(e) => {
                    eprintln!("pith worker: {e:#}");
                    backoff = next_error_backoff(backoff);
                }
            },
            Err(e) => {
                eprintln!("pith worker: {e:#}");
                backoff = next_error_backoff(backoff);
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(backoff.max(POLL_SECS)));
    }
}
