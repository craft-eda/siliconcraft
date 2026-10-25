//! Repository helpers. Every helper lives here so that no shell or Python
//! scripts are needed: `cargo xtask <command>`.

mod cache;
mod ci;
mod cmd;
mod labels;
mod layers;
mod runner;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "SiliconCraft repository helpers")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run every CI check: format, lint, test, licences, layering.
    Ci,
    /// Check crate dependencies against the layer table in `xtask/layers.toml`.
    Layers,
    /// Sync GitHub labels with `.github/labels.tsv`.
    Labels {
        /// Also delete labels that are not in the file.
        #[arg(long)]
        prune: bool,
    },
    /// Manage the self-hosted CI runner on this machine.
    Runner {
        #[command(subcommand)]
        action: runner::Action,
    },
    /// Show build-cache statistics.
    Cache {
        /// Delete the cargo target directory. sccache refills it quickly.
        #[arg(long)]
        clean_target: bool,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Ci => ci::run(),
        Command::Layers => layers::check(&workspace_root()),
        Command::Labels { prune } => labels::sync(&workspace_root(), prune),
        Command::Runner { action } => runner::run(&action),
        Command::Cache { clean_target } => {
            if clean_target {
                cache::clean_target(&workspace_root())?;
            }
            cache::stats()
        }
    }
}

/// The workspace root: the parent of the xtask crate.
fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}
