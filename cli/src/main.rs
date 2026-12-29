use anyhow::Result;
use clap::{Parser, Subcommand};
use anyhow::{bail, Context};
use pith_core::config::{Config, Provider};
use coppice_connectors::probe::{self, ProbeEnv};
use coppice_connectors::sign_in::{self, Readiness};
use pith_core::filer;
use pith_core::inbox;
use pith_core::assertions::AssertionBody;
use pith_core::feedback::{self, DecisionRequest, EditRequest, MemoryFilter, RefreshRequired};
use pith_core::ids::{AssertionId, BatchId, EntityId, FactId};
use pith_core::memory::Memory;
use pith_core::questions;
use serde_json::{json, Value};
use std::time::Duration;
use pith_core::kb::Kb;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "pith", version)]
struct Cli {
    /// Knowledge base folder (defaults to kb_path in the config)
    #[arg(long, global = true)]
    kb: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a new knowledge base
    Init {
        dir: PathBuf,
        #[arg(long)]
        owner: String,
        #[arg(long = "alias")]
        aliases: Vec<String>,
    },
    /// Capture a note into the inbox (`-` reads stdin)
    Add {
        /// The note; several words are joined with single spaces
        text: Vec<String>,
    },
    /// Run the background filer until stopped
    Worker,
    /// File waiting notes
    File {
        /// Ignore the batch window and file everything waiting now
        #[arg(long)]
        now: bool,
    },
    /// Show waiting and failed notes and connector readiness
    Status,
    /// Answer open questions one tap at a time (Enter skips)
    Questions,
    /// Inspect what Pith has learned and make reversible owner decisions
    Memory {
        #[command(subcommand)]
        command: MemoryCommand,
    },
    /// Fix or retract a fact
    Fix {
        fact: String,
        #[arg(long, conflicts_with = "set")]
        retract: bool,
        /// field=value; fields: owner, status, when, due, project
        #[arg(long)]
        set: Option<String>,
    },
    /// Undo everything one batch wrote
    Undo { batch: String },
    /// Ask a question about your notes; every claim is checked against its sources
    Ask {
        question: String,
        /// Print the verified answer as JSON
        #[arg(long)]
        json: bool,
    },
    /// Score the golden cases: filing facts and answering their questions
    Eval {
        /// Folder of cases (each with notes.md, expected_facts.jsonl, questions.jsonl)
        #[arg(long, default_value = "fixtures/public")]
        cases: PathBuf,
        /// Use the configured model and write its replies, note text included, to each
        /// case's replay/ folder; without --record or --live, replies come from those
        /// recordings and nothing goes online
        #[arg(long, conflicts_with = "live")]
        record: bool,
        /// Use the configured model without recording anything (for private cases)
        #[arg(long)]
        live: bool,
        /// The owner's name in the made-up notes
        #[arg(long, default_value = "Minh")]
        owner: String,
    },
    /// Recompute state, views and the index from the facts
    Rebuild,
    /// Send a prompt to the configured model and print the JSON reply
    #[command(hide = true)]
    DebugModel { prompt: String },
    /// Local stdio read transport and device-local audit. Feature builds only.
    #[cfg(feature = "external-memory")]
    External {
        #[command(subcommand)]
        command: ExternalCommand,
    },
}

#[cfg(feature = "external-memory")]
#[derive(Subcommand)]
enum ExternalCommand {
    /// Serve grant-filtered reads on local stdio. Real-client binding stays unavailable.
    Stdio,
    /// Show bounded device-local audit metadata
    Audit,
    /// Clear device-local audit metadata
    ClearAudit,
}

#[derive(Subcommand)]
enum MemoryCommand {
    /// List beliefs, affected items, source excerpts and decision/batch IDs
    List {
        #[arg(long)]
        project: Option<String>,
        /// alias, terminology, exclusion, entity, hierarchy, relationship, preference, or supersession
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        confirmed: Option<bool>,
        #[arg(long)]
        search: Option<String>,
    },
    /// Show assertion IDs or one registry entry key and its revision; writes nothing
    Preview {
        #[arg(required = true)]
        candidates: Vec<String>,
    },
    /// Confirm, reject, dismiss or forget previewed IDs; type save to commit
    Decide {
        #[arg(long)]
        revision: String,
        #[arg(long, required = true, value_delimiter = ',')]
        candidate: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        confirm: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        reject: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        dismiss: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        forget: Vec<String>,
        /// Prevent relearning rejected or forgotten beliefs in the same scope
        #[arg(long)]
        exclude: bool,
    },
    /// Review one registry alias or inferred entity; type save to commit
    RegistryDecide {
        key: String,
        #[arg(long)]
        revision: String,
        /// confirm, reject, forget or exclude (as shown in preview)
        #[arg(long)]
        action: String,
    },
    /// Replace a previewed belief with an assertion body (JSON); source notes are kept
    Edit {
        target: String,
        #[arg(long)]
        revision: String,
        #[arg(long)]
        body: String,
    },
    /// Show identity merge impact and its revision; writes nothing
    IdentityPreview { from: String, into: String },
    /// Save a previewed identity merge after reviewing its impact
    Merge {
        from: String,
        into: String,
        #[arg(long)]
        revision: String,
    },
    /// Reverse a batch (use the owning batch ID for exclusions); source notes and Git history are kept
    Undo { batch: String },
}

fn assertion_ids(ids: Vec<String>) -> Vec<AssertionId> {
    ids.into_iter().map(AssertionId::new).collect()
}

fn show(value: Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

fn reviewed(input: &mut dyn BufRead) -> Result<bool> {
    println!("Source notes and Git history stay intact. Type save to commit; anything else cancels.");
    std::io::stdout().flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let save = line.trim() == "save";
    if !save {
        println!("Canceled; nothing saved.");
    }
    Ok(save)
}

fn checked_preview(
    m: &Memory, ids: &[AssertionId], revision: Option<&str>,
) -> Result<feedback::DecisionPreview> {
    let preview = m.decision_preview(ids)?;
    if preview.candidate_ids.len() != ids.len() || revision.is_some_and(|r| r != preview.revision) {
        return Err(RefreshRequired("Preview the current memory candidates again.".into()).into());
    }
    Ok(preview)
}

fn run_memory(kb: &Kb, command: MemoryCommand, input: &mut dyn BufRead) -> Result<()> {
    let m = Memory::shared(kb)?;
    let now = || chrono::Local::now().fixed_offset();
    match command {
        MemoryCommand::List { project, kind, confirmed, search } =>
            show(json!(m.memory_entries(&MemoryFilter { project: project.map(EntityId::new), kind, confirmed, search })))?,
        MemoryCommand::Preview { candidates } => {
            if let [key] = candidates.as_slice() {
                if key.starts_with("entity:") || key.starts_with("registry-alias:") {
                    return show(json!(feedback::registry_preview(&m, key)?));
                }
            }
            let preview = checked_preview(&m, &assertion_ids(candidates), None)?;
            let bodies: std::collections::BTreeMap<_, _> = m.k.assertions.iter()
                .filter(|a| preview.candidate_ids.contains(&a.id)).map(|a| (&a.id, &a.body)).collect();
            show(json!({ "preview": preview, "bodies": bodies }))?;
        }
        MemoryCommand::Decide { revision, candidate, confirm, reject, dismiss, forget, exclude } => {
            let req = DecisionRequest {
                expected_revision: revision, candidate_ids: assertion_ids(candidate),
                confirm: assertion_ids(confirm), reject: assertion_ids(reject),
                dismiss: assertion_ids(dismiss), forget: assertion_ids(forget), exclude,
            };
            let preview = checked_preview(&m, &req.candidate_ids, Some(&req.expected_revision))?;
            if exclude && (req.reject.is_empty() && req.forget.is_empty()
                || req.reject.iter().chain(&req.forget).any(|id| {
                    !preview.candidates.iter().any(|e| e.assertion.as_ref() == Some(id) && e.offer_exclusion)
                }))
            {
                bail!("--exclude requires a scoped rejection or forget decision for each selected target; nothing saved");
            }
            for entry in &preview.candidates {
                let id = entry.assertion.as_ref().context("missing memory candidate ID")?;
                for (action, ids) in [("Confirm", &req.confirm), ("Reject", &req.reject),
                    ("Dismiss", &req.dismiss), ("Forget", &req.forget)] {
                    if ids.contains(id) {
                        let exclusion = exclude && entry.offer_exclusion && matches!(action, "Reject" | "Forget");
                        println!("{action}: {}{}", entry.belief, if exclusion { " (and exclude in this scope)" } else { "" });
                    }
                }
            }
            if reviewed(input)? {
                println!("{}", feedback::decide(kb, &req, now())?);
            }
        }
        MemoryCommand::RegistryDecide { key, revision, action } => {
            let decision: feedback::RegistryAction = serde_json::from_value(json!(action))
                .context("use --action confirm, reject, forget or exclude")?;
            let preview = feedback::registry_preview(&m, &key)?;
            if preview.revision != revision {
                return Err(RefreshRequired("Preview the current registry entry again.".into()).into());
            }
            if !preview.actions.contains(&decision) {
                bail!("that decision is not available for this registry entry");
            }
            println!("{decision:?}: {}", preview.entry.belief);
            for excerpt in &preview.entry.excerpts {
                if excerpt.historical {
                    println!("  Historical: “{}”", excerpt.quote);
                } else {
                    println!("  “{}”", excerpt.quote);
                }
            }
            if reviewed(input)? {
                println!("{}", feedback::decide_registry(kb, &key, &revision, decision, now())?);
            }
        }
        MemoryCommand::Edit { target, revision, body } => {
            let target = AssertionId::new(target);
            let preview = checked_preview(&m, std::slice::from_ref(&target), Some(&revision))?;
            let body: AssertionBody = serde_json::from_str(&body).context("invalid assertion body")?;
            println!("Replace {} with:", preview.candidates[0].belief);
            show(json!(body))?;
            if reviewed(input)? {
                println!("{}", feedback::edit(kb, &EditRequest {
                    target, expected_revision: revision, body, sources: None,
                }, now())?);
            }
        }
        MemoryCommand::IdentityPreview { from, into } =>
            show(json!(m.identity_impact_at(&EntityId::new(from), &EntityId::new(into), now())?))?,
        MemoryCommand::Merge { from, into, revision } => {
            let impact = m.identity_impact_at(&EntityId::new(from), &EntityId::new(into), now())?;
            if impact.revision != revision {
                return Err(RefreshRequired("Preview the identity merge again.".into()).into());
            }
            show(json!(impact))?;
            if !impact.compatible || impact.cycle_risk {
                bail!("this identity merge cannot be applied");
            }
            if reviewed(input)? {
                println!("{}", feedback::apply_identity_merge(kb, &impact.from, &impact.into, &revision, now())?);
            }
        }
        MemoryCommand::Undo { batch } => {
            let batch = BatchId::new(batch);
            let entry = questions::list_batches(&m.k, &m.notes, &m.reg, &m.st).into_iter()
                .find(|b| b.batch == batch && b.can_undo).context("this batch cannot be undone")?;
            println!("Undo {}:", entry.batch);
            for fact in entry.facts {
                println!("  {fact}");
            }
            if reviewed(input)? {
                println!("{}", questions::undo_batch(kb, &batch, now())?);
            }
        }
    }
    Ok(())
}

fn open_kb(flag: Option<PathBuf>) -> Result<Kb> {
    let root = match flag {
        Some(p) => p,
        None => Config::load_from(&Config::path())?
            .kb_path
            .context("no knowledge base: pass --kb or set kb_path in the config")?,
    };
    Kb::open(&root)
}

fn status(kb: &Kb) -> Result<()> {
    let (notes, k, reg, st) = pith_core::library::load_world(kb)?;
    let pending = filer::pending(kb, &k, &notes);
    println!("unfiled notes: {}", pending.len());
    let failed = filer::failed_reasons(&k, &pending);
    println!("failed notes: {}", failed.len());
    println!("skipped fact-file lines: {}", k.warnings.len());
    for w in k.warnings.iter().take(3) {
        println!("  {w}");
    }
    for (note, why) in failed {
        println!("  {note}: {why}");
    }
    println!("open questions: {}", questions::derive(&k, &reg, &st).len());
    // The connector the config selects, not a hardcoded one.
    let cfg = Config::load_from(&Config::path())?;
    let Provider::Connector { id, .. } = &cfg.provider;
    let desc = coppice_connectors::get(id).with_context(|| format!("unknown connector `{id}`"))?;
    let home = dirs_home();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = probe::augment_path(&home, &path);
    let lookup = |k: &str| std::env::var(k).ok();
    let env = ProbeEnv { home: &home, path: &path, command_override: None, env_lookup: &lookup };
    let report = probe::probe(desc, &env, Duration::from_secs(10));
    let readiness = match sign_in::assess(desc, &env, report.binary.as_deref(), Duration::from_secs(10)) {
        Readiness::NotOnPath => format!("{} not found on PATH", desc.binary),
        Readiness::FoundNotSignedIn => "found, but not signed in".to_string(),
        Readiness::Ready => "ready".to_string(),
        Readiness::Found => "found (sign-in not checked)".to_string(),
    };
    println!("{}: {readiness}", desc.id);
    Ok(())
}

fn run_questions(kb: &Kb, input: &mut dyn BufRead) -> Result<()> {
    let (_notes, k, reg, st) = pith_core::library::load_world(kb)?;
    let qs = questions::derive(&k, &reg, &st);
    if qs.is_empty() {
        println!("no open questions");
        return Ok(());
    }
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let m = Memory::shared(kb)?;
        let Some(q) = questions::derive(&m.k, &m.reg, &m.st).into_iter()
            .find(|q| !seen.contains(&q.id)) else { break; };
        seen.insert(q.id.clone());
        println!("{}", q.prompt);
        for (n, o) in q.options.iter().enumerate() {
            println!("  {}) {}", n + 1, o.label(&m.reg, q.link.as_ref()));
        }
        if let Some(link) = &q.link {
            println!("  Or type pick followed by task numbers (e.g. pick 1,2):");
            for (i, candidate) in link.candidates.iter().enumerate() {
                println!("    {}. {} → {}", i + 1, candidate.child_name, candidate.parent_name);
                for excerpt in &candidate.excerpts {
                    if excerpt.historical {
                        println!("       Historical: “{}”", excerpt.quote);
                    } else {
                        println!("       “{}”", excerpt.quote);
                    }
                }
            }
        }
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let index = |s: &str| s.trim().parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let option = index(line).and_then(|n| q.options.get(n));
        if let Some(link) = &q.link {
            use questions::AnswerOption::*;
            let picking = if let Some(subset) = line.strip_prefix("pick ") {
                let ids: Option<Vec<_>> = subset.split(',').map(|s| {
                    index(s).and_then(|i| link.candidates.get(i)).map(|c| c.assertion.clone())
                }).collect();
                ids.map(|ids| (ids, false))
            } else {
                match option {
                    Some(LinkBoth) => Some((link.candidate_ids.clone(), false)),
                    Some(LinkNeither) => Some((vec![], false)),
                    Some(LinkDismiss) => Some((vec![], true)),
                    Some(LinkSubset(children)) => Some((link.candidates.iter()
                        .filter(|c| children.contains(&c.child)).map(|c| c.assertion.clone()).collect(), false)),
                    _ => None,
                }
            };
            let Some((picked, dismiss)) = picking else {
                println!("  not an option, skipped");
                continue;
            };
            let latest = Memory::shared(kb)?;
            let preview = questions::link_answer_preview(&latest, &q.id, &link.revision, &link.candidate_ids)?;
            for candidate in &preview.candidates {
                let verb = if dismiss { "Dismiss" } else if picked.contains(&candidate.assertion) { "Confirm" } else { "Reject" };
                println!("  {verb}: {} → {}", candidate.child_name, candidate.parent_name);
            }
            if reviewed(input)? {
                questions::answer_link_subset(kb, &q.id, &preview.revision, &preview.candidate_ids, &picked, dismiss,
                    chrono::Local::now().fixed_offset())?;
                println!("  done");
            }
        } else if let Some(choice) = option {
            if let Some((from, into)) = questions::answer_identity_pair(&q, choice) {
                let impact = m.identity_impact_at(from, into, chrono::Local::now().fixed_offset())?;
                show(json!(impact))?;
                if impact.compatible && !impact.cycle_risk && reviewed(input)? {
                    questions::answer_identity(kb, &q.id, from, into, &impact.revision, chrono::Local::now().fixed_offset())?;
                    println!("  done");
                }
            } else {
                questions::answer(kb, &q, choice, chrono::Local::now().fixed_offset())?;
                println!("  done");
            }
        } else {
            println!("  not an option, skipped");
        }
    }
    Ok(())
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Init { dir, owner, aliases } => {
            let kb = Kb::init(&dir, &owner, &aliases)?;
            println!("initialised knowledge base at {} (device {})", kb.root.display(), kb.device);
        }
        Command::Add { text } => {
            let text = match text.as_slice() {
                [only] if only == "-" => {
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf)?;
                    buf
                }
                [] => bail!("nothing to add: pass text, or `-` to read stdin"),
                words => words.join(" "),
            };
            let kb = open_kb(cli.kb)?;
            let note = inbox::append(&kb, &text, chrono::Local::now().fixed_offset())?;
            println!("{}", note.id);
        }
        Command::Worker => {
            let kb = open_kb(cli.kb)?;
            let cfg = Config::load_from(&Config::path())?;
            let model = pith_core::llm::model_from_config(&cfg)?;
            println!("filing in the background; press Ctrl-C to stop");
            filer::run_worker(&kb, model.as_ref(), &cfg)?;
        }
        Command::File { now } => {
            let kb = open_kb(cli.kb)?;
            let cfg = Config::load_from(&Config::path())?;
            let model = pith_core::llm::model_from_config(&cfg)?;
            let mut filed_any = false;
            while let Some(r) = filer::run_once(&kb, model.as_ref(), &cfg, now, chrono::Local::now().fixed_offset())? {
                filed_any = true;
                println!("filed {}, no facts {}, failed {}, unconfirmed {} ({:?})", r.filed, r.no_facts, r.failed.len(), r.unconfirmed, r.commit);
                for (note, why) in &r.failed {
                    println!("  failed {note}: {why}");
                }
            }
            if !filed_any {
                println!("nothing to file");
            }
        }
        Command::Status => status(&open_kb(cli.kb)?)?,
        Command::Questions => run_questions(&open_kb(cli.kb)?, &mut std::io::stdin().lock())?,
        Command::Memory { command } => run_memory(&open_kb(cli.kb)?, command, &mut std::io::stdin().lock())?,
        Command::Fix { fact, retract, set } => {
            let kb = open_kb(cli.kb)?;
            let (fact, now) = (FactId::new(fact), chrono::Local::now().fixed_offset());
            let batch = match (retract, set) {
                (true, None) => questions::retract(&kb, &fact, now)?,
                (false, Some(kv)) => {
                    let (field, value) = kv.split_once('=').context("use --set field=value")?;
                    questions::replace_field(&kb, &fact, field.trim(), value.trim(), now)?
                }
                _ => bail!("pass exactly one of --retract or --set field=value"),
            };
            println!("{batch}");
        }
        Command::Undo { batch } => {
            let kb = open_kb(cli.kb)?;
            let undo = questions::undo_batch(&kb, &BatchId::new(batch), chrono::Local::now().fixed_offset())?;
            println!("{undo}");
        }
        Command::Ask { question, json } => {
            let kb = open_kb(cli.kb)?;
            let cfg = Config::load_from(&Config::path())?;
            let model = pith_core::llm::model_from_config(&cfg)?;
            let (ans, bundle) = pith_core::ask::ask(&kb, model.as_ref(), &cfg, &question, chrono::Local::now().fixed_offset())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&ans)?);
            } else {
                print!("{}", pith_core::ask::render(&ans, &bundle));
            }
        }
        Command::Eval { cases, record, live, owner } => {
            use pith_core::llm::replay::{Recorder, Replay};
            let report = if record || live {
                let cfg = Config::load_from(&Config::path())?;
                let model = pith_core::llm::model_from_config(&cfg)?;
                let model = model.as_ref();
                if record {
                    pith_core::eval::run_with(&|case| Box::new(Recorder::new(model, &case.join("replay"))), &cases, &owner)?
                } else {
                    pith_core::eval::run(model, &cases, &owner)?
                }
            } else {
                pith_core::eval::run_with(&|case| Box::new(Replay::from_dir(&case.join("replay"))), &cases, &owner)?
            };
            println!("{report}");
            if !report.passed() {
                std::process::exit(1);
            }
        }
        Command::Rebuild => {
            filer::rebuild(&open_kb(cli.kb)?)?;
            println!("rebuilt state, views and index");
        }
        Command::DebugModel { prompt } => {
            // Config is per-machine; a missing file means defaults.
            let cfg = Config::load_from(&Config::path())?;
            let model = pith_core::llm::model_from_config(&cfg)?;
            let req = pith_core::llm::JsonRequest {
                system: "Answer the user's request.".into(),
                user: prompt,
                schema: serde_json::json!({"type": "object"}),
            };
            let v = model.complete_json(&req)?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        #[cfg(feature = "external-memory")]
        Command::External { command } => run_external(cli.kb, command)?,
    }
    Ok(())
}

#[cfg(feature = "external-memory")]
fn run_external(kb_flag: Option<PathBuf>, command: ExternalCommand) -> Result<()> {
    let mut runtime = pith_core::external::Runtime::open_default()?;
    match command {
        ExternalCommand::Audit => {
            let now = pith_core::external::unix_now();
            eprintln!("external audit");
            println!("{}", serde_json::to_string_pretty(&runtime.audit(now))?);
        }
        ExternalCommand::ClearAudit => {
            runtime.clear_audit()?;
            eprintln!("cleared external audit");
        }
        ExternalCommand::Stdio => {
            let _ = kb_flag;
            // Real-client binding is still unavailable. Keep protocol stdout clean.
            eprintln!("external stdio is unavailable until a real client is approved");
            runtime.shutdown();
            bail!("external stdio is unavailable until a real client is approved");
        }
    }
    Ok(())
}
