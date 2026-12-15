//! `jarvis` command-line interface.

use clap::Parser;

/// Jarvis: a fast, model-agnostic voice + screen agent for Windows.
#[derive(Debug, Parser)]
#[command(name = "jarvis", version, about)]
struct Cli {}

fn main() -> anyhow::Result<()> {
    let _cli = Cli::parse();
    Ok(())
}
