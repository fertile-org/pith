use anyhow::Result;
use clap::{Parser, Subcommand};
use anyhow::{bail, Context};
use pith_core::config::Config;
use coppice_connectors::probe::{self, ProbeEnv};
use pith_core::filer;
use pith_core::inbox;
use pith_core::store;
use std::time::Duration;
use pith_core::kb::Kb;
use std::io::Read;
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
    Add { text: Option<String> },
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
    for (note, why) in failed {
        println!("  {note}: {why}");
    }
    println!("open questions: 0");
    let desc = coppice_connectors::get(coppice_connectors::CLAUDE_CODE).context("claude-code connector")?;
    let home = dirs_home();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = probe::augment_path(&home, &path);
    let lookup = |k: &str| std::env::var(k).ok();
    let env = ProbeEnv { home: &home, path: &path, command_override: None, env_lookup: &lookup };
    let report = probe::probe(desc, &env, Duration::from_secs(10));
    let readiness = match (&report.binary, report.auth_ok()) {
        (None, _) => "claude not found on PATH",
        (Some(_), true) => "ready",
        (Some(_), false) => "found, but not signed in",
    };
    println!("claude-code: {readiness}");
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
            let text = match text.as_deref() {
                Some("-") => {
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf)?;
                    buf
                }
                Some(t) => t.to_string(),
                None => bail!("nothing to add: pass text, or `-` to read stdin"),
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
