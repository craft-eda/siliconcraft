//! The commands of `cargo xtask` that need the platform crates. The driver (package `xtask`)
//! runs this binary on demand, so its own commands start without building the stack.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod aig_stats;
mod antenna_compare;
mod arith_bench;
mod arith_mul;
mod bench;
mod bench_metrics;
mod bench_snapshot;
mod bench_upload;
mod benchmarks;
mod brand;
mod buffered;
mod capabilities;
mod cell_class;
mod cite;
mod codelinks;
#[cfg(test)]
mod codes;
mod corpus;
mod coverage;
mod cts_attr;
mod cts_compare;
mod def_roundtrip;
mod docs;
mod drc_compare;
mod drc_tiles;
mod equiv;
mod flat_map;
mod footprint;
mod frontend;
mod fuzz;
mod fuzz_synth;
mod help_examples;
mod hier_bench;
mod ispd08;
mod ispd24;
mod lstsq;
mod mdtext;
mod object_io;
mod oracle;
mod oracle_logic;
mod oracle_script;
mod place;
mod place_eval;
mod ppa_goals;
mod profile_bench;
mod prose;
mod pulp;
mod ref_designs;
mod ref_pnr;
mod ref_synth;
mod reference;
mod result_store;
mod route_detailed;
mod route_eval;
mod sat_budget;
mod sec;
mod slang_settings;
mod spef_roundtrip;
mod spice;
mod sram;
mod stats;
mod synth_area;
mod synth_compare;
mod timing;
mod tree_bench;
mod view_bench;
mod view_client;
mod wire_nets;
mod wire_rc_fit;
mod wire_sinks;

pub use xtask::{cmd, examples, labels, workspace_root};

/// The counting allocator for the memory measurement of `bench timing`; off outside it.
#[global_allocator]
static ALLOC: sc_alloc_probe::Live = sc_alloc_probe::Live::new();

use std::path::PathBuf;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand};

/// The commands that run here. The driver lists each with the same name and description.
#[derive(Parser)]
#[command(
    name = "xtask",
    bin_name = "cargo xtask",
    about = "SiliconCraft repository helpers"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Render the supplied brand artwork without changing its colours or proportions.
    Brand {
        #[command(subcommand)]
        action: brand::Action,
    },
    /// Print the parser coverage per format. Fails if an inventory entry has no construct row
    /// or a construct row has no inventory entry.
    Coverage,
    /// Commands of the equivalence check that need the pinned tools.
    Equiv {
        #[command(subcommand)]
        action: equiv::Action,
    },
    /// Checks of the RTL frontend that need local files.
    Frontend {
        #[command(subcommand)]
        action: frontend::Action,
    },
    /// Fuzz a reader with cargo-fuzz (optional; not part of CI).
    Fuzz {
        /// The fuzz target.
        #[arg(value_enum)]
        target: fuzz::Target,
        /// How long to run.
        #[arg(long, default_value_t = 60)]
        seconds: u32,
        /// `synth-diff` only: the seed of the first generated module.
        #[arg(long)]
        seed: Option<u64>,
        /// `synth-diff` only: the flow under test.
        #[arg(long, value_enum)]
        flow: Option<fuzz_synth::Flow>,
    },
    /// Generate, build or serve the documentation site in `docs/site`.
    Docs {
        #[command(subcommand)]
        action: Option<docs::Action>,
    },
    /// Run the examples of the command help and compare their output with the recorded output
    /// (`crates/sc-app/help/examples.json`). Needs `SC_SKY130_HD` (run inside `nix develop`).
    HelpExamples {
        /// Record the output instead of failing on a difference.
        #[arg(long)]
        bless: bool,
        /// Keep the recorded output of an example whose tool is missing (worker, equivalence
        /// tools) unchecked and report it; without this flag such an example is an error.
        #[arg(long)]
        allow_skip: bool,
    },
    /// Compare a reader with the reference parser of its format.
    Oracle {
        #[command(subcommand)]
        format: oracle::Format,
    },
    /// Print masters, pin-list sharing and the exact scale of the ISPD 2005 benchmarks.
    /// Needs `SC_ISPD2005` (run inside `nix develop .#bench`).
    Ispd2005Stats,
    /// Run a benchmark suite: check the inputs and the pinned reference table, optionally load them.
    Bench {
        #[command(subcommand)]
        suite: bench::Suite,
    },
    /// Measure the hierarchy browser on a checkpoint: the index, its trigram index and a filter in
    /// process, and over the route the requests of the base and the head builds back to back, at
    /// each thread count, once the load average is low enough.
    HierBench(hier_bench::Options),
    /// Measure the in-process SAT conflict budget on the generated query set.
    SatBudget {
        /// The folder for the raw results. Default: `.scratch/experiments/sat-budget` in the
        /// workspace root.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Abstract black-box SRAM views: fit the model, generate LEF and Liberty, run the demo.
    Sram {
        #[command(subcommand)]
        action: sram::Action,
    },
    /// The viewer gate: build the tile pyramid of each design of `bench/view.toml`, serve it and
    /// replay the camera route over an injected link, then check the gates G1 to G6. The designs
    /// that run in CI when none is named; Ibex needs `nix develop .#synth`.
    ViewBench(view_bench::Options),
    /// Fit the capacitance knobs of signal nets (rate and sink stub) per net to a reference
    /// SPEF, and judge the fit on results not used for it.
    WireRcFit(wire_rc_fit::Options),
    /// Compare two SPEF files of one placed design per sink: the resistance of the path from
    /// the driver and the Elmore delay, the estimate over the reference, by sink count.
    WireSinks(wire_sinks::Options),
    /// Write the table of the nets of a routed and extracted design that `wire-fit` reads (sinks,
    /// Steiner length, routed length, extracted capacitance), from its checkpoint or from its
    /// SPEF and DEF files.
    WireNets(wire_nets::Options),
}

#[allow(
    clippy::too_many_lines,
    reason = "one match dispatches the repository helper commands"
)]
fn main() -> Result<()> {
    xtask::check_workspace()?;
    let cli = Cli::parse();
    match cli.command {
        Command::Brand { action } => brand::run(action),
        Command::Coverage => coverage::run(),
        Command::Equiv { action } => equiv::run(&workspace_root(), &action),
        Command::Frontend { action } => frontend::run(&workspace_root(), &action),
        Command::Fuzz {
            target,
            seconds,
            seed,
            flow,
        } => fuzz::run(target, seconds, seed, flow),
        Command::Docs { action } => docs::run(
            &workspace_root(),
            action.unwrap_or_default(),
            &full_command(),
        ),
        Command::HelpExamples { bless, allow_skip } => {
            help_examples::run(&workspace_root(), bless, allow_skip)
        }
        Command::Oracle { format } => oracle::run(&workspace_root(), &format),
        Command::Ispd2005Stats => stats::run(),
        Command::Bench { suite } => bench::run(&workspace_root(), &suite),
        Command::HierBench(options) => hier_bench::run(&options),
        Command::SatBudget { out } => sat_budget::run(
            &out.unwrap_or_else(|| workspace_root().join(".scratch/experiments/sat-budget")),
        ),
        Command::Sram { action } => sram::run(&workspace_root(), &action),
        Command::ViewBench(options) => view_bench::run(&workspace_root(), &options),
        Command::WireRcFit(options) => wire_rc_fit::run(&options),
        Command::WireSinks(options) => wire_sinks::run(&options),
        Command::WireNets(options) => wire_nets::run(&options),
    }
}

/// The whole `cargo xtask` command line for the generated command page: the commands of the
/// driver, with the ones that run here taken from this binary (they have the real arguments).
fn full_command() -> clap::Command {
    let here = Cli::command();
    let mut full = xtask::Cli::command();
    let names: Vec<String> = xtask::forwarded();
    for name in names {
        let Some(real) = here.find_subcommand(&name) else {
            continue;
        };
        full = full.mut_subcommand(&name, |_| real.clone());
    }
    full
}

/// The folder of this package, below the run-time workspace root (tests).
#[cfg(test)]
fn xtask_dir() -> &'static std::path::Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| workspace_root().join("xtask-stack"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_driver_lists_exactly_these_commands_with_their_description() {
        let here = Cli::command();
        let driver = xtask::Cli::command();
        let forwarded = xtask::forwarded();
        let mut mine: Vec<&str> = here
            .get_subcommands()
            .map(clap::Command::get_name)
            .collect();
        mine.sort_unstable();
        let mut theirs: Vec<&str> = forwarded.iter().map(String::as_str).collect();
        theirs.sort_unstable();
        assert_eq!(mine, theirs);
        for sub in here.get_subcommands() {
            let stub = driver.find_subcommand(sub.get_name()).unwrap();
            assert_eq!(
                sub.get_about().map(ToString::to_string),
                stub.get_about().map(ToString::to_string),
                "description of `{}`",
                sub.get_name()
            );
        }
    }

    #[test]
    fn the_full_command_has_the_real_arguments_of_every_command() {
        let full = full_command();
        let bench = full.find_subcommand("bench").unwrap();
        assert!(bench.get_subcommands().count() > 0);
        assert!(full.find_subcommand("ci").is_some());
    }
}
