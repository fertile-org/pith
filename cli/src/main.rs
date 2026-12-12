use anyhow::Result;
use clap::{Parser, Subcommand};
use anyhow::{bail, Context};
use pith_core::config::Config;
use pith_core::inbox;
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
    }
    Ok(())
}
