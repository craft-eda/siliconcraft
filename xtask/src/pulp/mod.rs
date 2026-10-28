//! `cargo xtask bench corpus`: the PULP benchmark suite as a corpus.
//!
//! The package comes from nix (`SC_PULP_BENCH`, `nix/pulp-bench.nix`) in `nix develop .#synth`
//! and `.#ref`. `manifest` writes or checks `bench/corpus/pulp.toml` from it; `elaborate`
//! runs one elaboration target over the variants and writes a result file under
//! `bench/results/corpus/pulp/`. Results are tracking only.

mod elaborate;
pub(crate) mod filelist;
pub(crate) mod manifest;
pub(crate) mod results;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Subcommand, ValueEnum};

pub use elaborate::Tool;

/// The actions of `bench corpus`.
#[derive(Subcommand)]
pub enum Action {
    /// Write `bench/corpus/pulp.toml` from the package (`SC_PULP_BENCH`), or with `--check`
    /// fail if the file differs from what the package gives.
    Manifest {
        #[arg(long)]
        check: bool,
    },
    /// Elaborate the variants of the manifest and write a result file (tracking only). `sc`
    /// runs `rtl.read` and `synth.elaborate` with the pinned slang worker (`nix develop
    /// .#synth`); `yosys` runs the package's own `make elaborate` with `SC_YOSYS` (`nix develop
    /// .#ref`) in a writable copy of the package under `out/corpus/`.
    Elaborate {
        /// The tool that elaborates.
        #[arg(long, value_enum, default_value_t = Tool::Sc)]
        tool: Tool,
        /// A variant (`design.variant`); repeatable. All of the manifest when none is given.
        #[arg(long = "variant", value_name = "ID")]
        variants: Vec<String>,
        /// Skip variants whose cell count estimate is above this (`20k`, `5M`).
        #[arg(long, value_name = "CELLS", default_value = "5M")]
        max_size: String,
        /// The time limit of one variant, in seconds. A variant that reaches it is killed and
        /// recorded as `timeout`.
        #[arg(long, value_name = "SECONDS", default_value_t = 1800)]
        timeout: u64,
        /// The memory cap of one variant, in GiB: the sum of the resident sets of the process
        /// and its children, read every 100 ms. A variant above it is killed and recorded as
        /// `memory_cap`.
        #[arg(long, value_name = "GIB", default_value_t = 24)]
        mem_cap: u64,
        /// Print the summary but write no result file.
        #[arg(long)]
        dry: bool,
    },
    /// One variant through our frontend, for `elaborate`: writes its outcome as JSON.
    #[command(hide = true)]
    ElaborateOne {
        #[arg(long)]
        variant: String,
        #[arg(long)]
        out: PathBuf,
    },
}

/// The package directory.
pub(crate) fn package() -> Result<PathBuf> {
    std::env::var_os("SC_PULP_BENCH")
        .map(PathBuf::from)
        .context("SC_PULP_BENCH is not set; run inside `nix develop .#synth` or `.#ref`")
}

/// Runs an action.
pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::Manifest { check } => manifest::run(root, &package()?, *check),
        Action::Elaborate {
            tool,
            variants,
            max_size,
            timeout,
            mem_cap,
            dry,
        } => elaborate::run(
            root,
            &elaborate::Options {
                tool: *tool,
                variants: variants.clone(),
                max_cells: manifest::parse_cells(max_size)?,
                max_size: max_size.clone(),
                timeout_s: *timeout,
                mem_cap_mib: mem_cap * 1024,
                dry: *dry,
            },
        ),
        Action::ElaborateOne { variant, out } => elaborate::one(root, variant, out),
    }
}

/// Whether `t` is a valid tool name (for `clap`).
impl std::fmt::Display for Tool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.to_possible_value();
        f.write_str(v.as_ref().map_or("?", |v| v.get_name()))
    }
}
