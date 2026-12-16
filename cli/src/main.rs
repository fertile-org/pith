use anyhow::Result;
use clap::{Parser, Subcommand};
use anyhow::{bail, Context};
use pith_core::config::{Config, Provider};
use coppice_connectors::probe::{self, ProbeEnv};
use coppice_connectors::sign_in::{self, Readiness};
use pith_core::filer;
use pith_core::inbox;
use pith_core::entities::Registry;
use pith_core::ids::{BatchId, FactId};
use pith_core::questions;
use pith_core::state;
use pith_core::store;
use std::time::Duration;
use pith_core::kb::Kb;
use std::io::{BufRead, Read};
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
    let notes = inbox::read_all(kb)?;
    let k = store::load(kb)?;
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
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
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
    let notes = inbox::read_all(kb)?;
    let k = store::load(kb)?;
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let qs = questions::derive(&k, &reg, &st);
    if qs.is_empty() {
        println!("no open questions");
        return Ok(());
    }
    for (i, q) in qs.iter().enumerate() {
        println!("{}/{}  {}", i + 1, qs.len(), q.prompt);
        for (n, o) in q.options.iter().enumerate() {
            println!("  {}) {}", n + 1, o.label(&reg));
        }
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match line.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|n| q.options.get(n)) {
            Some(choice) => {
                questions::answer(kb, q, choice, chrono::Local::now().fixed_offset())?;
                println!("  done");
            }
            None => println!("  not an option, skipped"),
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
    }
    Ok(())
}
