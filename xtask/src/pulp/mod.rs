//! `cargo xtask bench corpus`: the PULP benchmark suite as a corpus.
//!
//! The package comes from nix (`SC_PULP_BENCH`, `nix/pulp-bench.nix`) in `nix develop .#synth`
//! and `.#ref`. `manifest` writes or checks `bench/corpus/pulp.toml` from it; `elaborate`
//! runs one elaboration target over the variants and writes a result file under
//! `bench/results/corpus/pulp/`. Results are tracking only.

mod elaborate;
pub(crate) mod filelist;
pub(crate) mod manifest;
mod proctree;
pub(crate) mod results;
pub(crate) mod slang_args;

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
        /// With `--tool sc`: read the variants without the Slang options (every knob of them
        /// at its default). The rows then say `slang_args_applied = false`. It is the baseline
        /// that shows what the options change.
        #[arg(long)]
        no_slang_options: bool,
    },
    /// Runs a command as a measured process tree, for `elaborate`: writes the measurement as
    /// JSON. Runs in its own process because the child rusage covers every child it reaped.
    #[command(hide = true)]
    Measure {
        #[arg(long)]
        timeout: u64,
        #[arg(long)]
        cap_kib: u64,
        #[arg(long)]
        log: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// The command and its arguments.
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    /// One variant through our frontend, for `elaborate`: writes its outcome as JSON.
    #[command(hide = true)]
    ElaborateOne {
        #[arg(long)]
        variant: String,
        #[arg(long)]
        out: PathBuf,
        /// Read the variant without the Slang options.
        #[arg(long)]
        no_slang_options: bool,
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
            no_slang_options,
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
                with_slang_args: !*no_slang_options,
            },
        ),
        Action::ElaborateOne {
            variant,
            out,
            no_slang_options,
        } => elaborate::one(root, variant, out, !*no_slang_options),
        Action::Measure {
            timeout,
            cap_kib,
            log,
            out,
            argv,
        } => proctree::run(
            argv,
            log,
            out,
            proctree::Limits {
                timeout: std::time::Duration::from_secs(*timeout),
                cap_kib: *cap_kib,
            },
        ),
    }
}

/// The name of the tool as `--tool` takes it.
impl std::fmt::Display for Tool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.to_possible_value();
        f.write_str(v.as_ref().map_or("?", |v| v.get_name()))
    }
}
