use anyhow::Result;
use clap::{Parser, Subcommand};
use pith_core::kb::Kb;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "pith", version)]
struct Cli {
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
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Init { dir, owner, aliases } => {
            let kb = Kb::init(&dir, &owner, &aliases)?;
            println!("initialised knowledge base at {} (device {})", kb.root.display(), kb.device);
        }
    }
    Ok(())
}
