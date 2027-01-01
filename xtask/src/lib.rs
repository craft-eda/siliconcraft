//! Repository helpers: `cargo xtask <command>`. This package is the driver. It depends on no
//! `sc-*` crate, so it builds in seconds. The commands that need the platform crates are in the
//! package `xtask-stack`; the driver forwards them to it (`xtask/src/stack.rs`).
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod affected;
mod bot;
mod buildtime;
mod cache;
mod ci;
mod citimes;
pub mod claim;
#[allow(clippy::must_use_candidate, clippy::missing_errors_doc)]
pub mod cmd;
mod conflict;
#[allow(clippy::must_use_candidate, clippy::missing_errors_doc)]
pub mod datasources;
#[allow(clippy::must_use_candidate, clippy::missing_errors_doc)]
pub mod examples;
#[allow(clippy::must_use_candidate, clippy::missing_errors_doc)]
pub mod kit;
#[allow(clippy::must_use_candidate, clippy::missing_errors_doc)]
pub mod labels;
mod layers;
mod lints;
mod local_ci;
mod lrat;
mod lsf;
mod merge;
mod names;
#[allow(clippy::must_use_candidate, clippy::missing_errors_doc)]
pub mod prose;
mod ratchet;
mod release;
mod runner;
mod screenshots;
mod stack;
mod targetsize;
mod testcache;
mod trailers;
mod vendor;
mod web;
pub mod wire_fit;
mod workflows;
mod worktree;

/// The pinned version and checksum of the Actions runner (for the startup script of the VM).
pub use runner::{SHA256_LINUX_X64 as RUNNER_SHA256_LINUX_X64, VERSION as RUNNER_VERSION};

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};

/// The arguments of a command that runs in `xtask-stack`: all of them, unread.
#[derive(Args)]
pub struct Forward {
    /// Passed on to the command in `xtask-stack`.
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "ARGS"
    )]
    pub args: Vec<OsString>,
}

/// The steps of `release-worker`.
#[derive(Subcommand)]
pub enum ReleaseWorker {
    /// Build the worker (`workers/slang/CMakeLists.txt`, static, no Nix) and write
    /// `libexec/siliconcraft/` and `share/doc/siliconcraft/licenses/` below the workspace root,
    /// where `include` of `dist-workspace.toml` takes them.
    Build {
        /// The `CMake` build folder (default `target/release-worker`).
        #[arg(long)]
        build_dir: Option<PathBuf>,
        /// Parallel jobs of the build (default: the generator's).
        #[arg(long)]
        jobs: Option<usize>,
    },
    /// Stage `libexec/siliconcraft/README` instead of a worker, for a platform whose archive
    /// carries none (dist's `include` needs the folder on every platform).
    NoWorker,
    /// Unpack a release archive and run a flow that elaborates `SystemVerilog` with an empty
    /// environment.
    Check {
        /// The archive (`.tar.xz`).
        archive: PathBuf,
    },
    /// Run `installer/install.sh` on a local archive into a temporary home, then run the
    /// installed `siliconcraft` from the link with an empty environment.
    Install {
        /// The archive (`.tar.xz`).
        archive: PathBuf,
    },
}

/// The driver's command line. The variants with a [`Forward`] only list the commands of
/// `xtask-stack` (name and one-line description, which `xtask-stack` tests for equality) and hand
/// the arguments on, including `--help`.
#[derive(Parser)]
#[command(about = "SiliconCraft repository helpers")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

/// The commands. The order is the order of the generated command page.
#[derive(Subcommand)]
pub enum Command {
    /// Render the supplied brand artwork without changing its colours or proportions.
    #[command(disable_help_flag = true)]
    Brand(Forward),
    /// Run the CI checks: format, lint, test, licences, layering, docs build. By default only
    /// the crates a change touches and their dependents (`--affected`); `--quick` is the merge
    /// gate (changed crates only).
    Ci {
        /// Select by the changed files (the default).
        #[arg(long, conflicts_with_all = ["full", "light", "quick", "recheck"])]
        affected: bool,
        /// The merge gate: the light steps, clippy and rustdoc of the whole workspace, and the
        /// tests of the changed crates only (no dependents). A workspace-wide change
        /// (`Cargo.lock`, the toolchain, ...) does not widen the tests either: the nightly
        /// `--full` run is the net.
        #[arg(long, conflicts_with_all = ["full", "light", "recheck"])]
        quick: bool,
        /// The light steps, clippy and rustdoc of the whole workspace, no tests: what `merge` runs after
        /// a clean rebase onto a moved `origin/main`.
        #[arg(long, conflicts_with_all = ["full", "light", "base"])]
        recheck: bool,
        /// Run every check on the whole workspace, the native workstation included.
        #[arg(long, conflicts_with_all = ["light", "quick", "recheck"])]
        full: bool,
        /// Run only the steps that build no workspace crate (formatting, dependency policy,
        /// layers, ratchets, lint table, repository text checks, docs prose): the pull request check.
        #[arg(long)]
        light: bool,
        /// The base of the change: the merge base with this ref (default `origin/main`).
        #[arg(long, conflicts_with_all = ["full", "light"])]
        base: Option<String>,
        /// Run every test binary, also the ones whose content already passed.
        #[arg(long, conflicts_with = "light")]
        no_test_cache: bool,
    },
    /// Print where the time of the recorded `ci` runs went: per run and per step (wall and CPU
    /// time, median and maximum, and the median number of compiled packages). `ci` appends one
    /// line per run to `sc-ci-times.jsonl` in the git common directory.
    CiTimes {
        /// How many of the newest runs to read.
        #[arg(long, default_value_t = 20)]
        last: usize,
        /// The record file (default `<git common dir>/sc-ci-times.jsonl`).
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Land a batch of green branches on `main` with about one CI run: cherry-pick them on
    /// `origin/main` in the merge worktree, run `ci` once (bisecting on a failure), push with
    /// `[skip ci]` when `origin/main` did not move, and fast-forward a clean main checkout.
    /// One merge runs at a time: a second one waits for the first (`--no-wait` fails instead).
    Merge {
        /// The branches to land (local or `origin/` names), in stacking order.
        #[arg(required_unless_present = "status")]
        branches: Vec<String>,
        /// Stack and test, but do not push.
        #[arg(long)]
        dry_run: bool,
        /// Fail at once, naming the holder, if another merge is running (default: wait for it).
        #[arg(long, conflicts_with = "status")]
        no_wait: bool,
        /// Keep `target/` of the merge worktree whatever its size.
        #[arg(long, conflicts_with = "status")]
        keep_target: bool,
        /// After the run, trim `target/` of the merge worktree when it is above this many GiB on
        /// disk: the incremental folders go first, the whole folder only if that is not enough.
        /// The default is 150: one worktree grew to 416 GB over many gate runs on a 945 GB disk
        /// and filled it twice.
        #[arg(long, default_value_t = merge::DEFAULT_TARGET_LIMIT_GIB, conflicts_with = "status")]
        target_limit_gib: u64,
        /// Print the merge that is running (branches, pid, start time) or `free`, and exit.
        #[arg(long, conflicts_with_all = ["branches", "dry_run"])]
        status: bool,
    },
    /// Print the parser coverage per format. Fails if an inventory entry has no construct row
    /// or a construct row has no inventory entry.
    #[command(disable_help_flag = true)]
    Coverage(Forward),
    /// Exit 0 when a commit (default `HEAD`) carries a `Local-CI: <tree>` trailer that names its
    /// own tree, written by `merge` after its CI run passed on that tree. The push workflow
    /// uses it to skip the repeated run.
    LocalCi {
        /// The commit to check.
        #[arg(long, default_value = "HEAD")]
        rev: String,
    },
    /// Check crate dependencies against the layer table in `xtask/layers.toml`.
    Layers,
    /// Measure the rebuild time of a one-line edit in command bodies of `sc-app` and in the
    /// domain crates `sc-timing`, `sc-db` and `sc-synth`: the build of `siliconcraft` (with the
    /// `sc-server` and `sc-tcl` tail) and of the test binaries of the crate, median of the runs,
    /// as JSON. Needs a clean tree for the edited files and a target folder of its own.
    BuildTime {
        /// The target folder (default `<workspace>/target/build-time`).
        #[arg(long)]
        target_dir: Option<PathBuf>,
        /// Runs per point; the median is the figure.
        #[arg(long, default_value_t = 3)]
        runs: usize,
        /// Only these points (default: all).
        #[arg(long)]
        only: Vec<String>,
        /// Also write the rows to this file.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Set `build_time` (the rows, `app_test_build_s` and the `sc-app` lines) in this cost
        /// record, for example `bench/corpus/identity-cost.json`.
        #[arg(long)]
        record: Option<PathBuf>,
    },
    /// Check the ratchets in `xtask/ratchet.toml` (debts that may only shrink); `--bless` lowers
    /// them to what the code holds and never raises one.
    Ratchet {
        /// Rewrite the table.
        #[arg(long)]
        bless: bool,
    },
    /// Steps of the scheduled benchmark that the GitHub App performs: open the results pull
    /// request, check it before the merge, start the next attempt of a run without a VM.
    Bot {
        #[command(subcommand)]
        action: bot::Action,
    },
    /// Check that every stored data file has a row with its source and licence in
    /// `data-sources.toml`, and print the counts by licence and the open rows.
    DataSources,
    /// The formal proof of the checker `sc-lrat`: translate its source to Lean again and compare,
    /// and check the proof. Both need the shell `.#proof`.
    Lrat {
        #[command(subcommand)]
        action: lrat::Action,
    },
    /// Fit the table of the signal wire capacitance per um by Steiner length
    /// (`crates/sc-timing/data`) to the extraction of routed runs, with the source of each row.
    WireFit(wire_fit::Options),
    /// Sync GitHub labels with `.github/labels.tsv`.
    Labels {
        /// Also delete labels that are not in the file.
        #[arg(long)]
        prune: bool,
    },
    /// Commands of the equivalence check that need the pinned tools.
    #[command(disable_help_flag = true)]
    Equiv(Forward),
    /// Checks of the RTL frontend that need local files.
    #[command(disable_help_flag = true)]
    Frontend(Forward),
    /// Fuzz a reader with cargo-fuzz (optional; not part of CI).
    #[command(disable_help_flag = true)]
    Fuzz(Forward),
    /// Manage the self-hosted CI runner on this machine.
    Runner {
        #[command(subcommand)]
        action: runner::Action,
    },
    /// Run a command in a batch job (LSF) on the build host pool of the local git config
    /// (`sc.lsf.*`), inside the dev shell, with the target folder and the mbx build cache on the
    /// local disk of the host.
    Lsf(lsf::Options),
    /// Agent worktrees: the Claude Code create and remove hooks.
    Worktree {
        #[command(subcommand)]
        action: worktree::Action,
    },
    /// The slang worker of a release archive: build it without Nix and stage it with its manifest
    /// and licences for dist, or check an unpacked archive with an empty environment.
    ReleaseWorker {
        #[command(subcommand)]
        action: ReleaseWorker,
    },
    /// Generate, build or serve the documentation site in `docs/site`.
    #[command(disable_help_flag = true)]
    Docs(Forward),
    /// The example kit of the user guide (the release asset `siliconcraft-example-kit.tar.xz`):
    /// build it from its pinned sources, or pin the sources again.
    ExampleKit {
        #[command(subcommand)]
        action: kit::Action,
    },
    /// Make the images of the README and the docs again from fixed inputs: the terminal recording
    /// (VHS, `docs/demo/tui.tape`) and the dark stills of the GUI (headless `sc-ui`). Runs in
    /// `nix develop .#demo` and starts itself there.
    Screenshots {
        /// What to make.
        #[arg(long, value_enum, default_value = "tui")]
        only: screenshots::Only,
        /// The folder of the images (default `docs/site/public/demo`).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// The workstation in the browser: build the wasm bundle of `sc-ui` and put it with the
    /// static exports of designs (`sc-ui --export-web`) in one folder for a static host. Needs
    /// `wasm-bindgen` (dev shell).
    Web(web::Options),
    /// Run the examples of the guide pages in a fresh example kit with the built `siliconcraft`
    /// first on `PATH`, and compare their output with the page. Needs `SC_SKY130_HD` (run
    /// inside `nix develop`).
    Examples {
        /// Write the output blocks instead of failing on a difference.
        #[arg(long)]
        bless: bool,
        /// Run only this guide page (its file stem) and the pages it requires.
        #[arg(long)]
        only: Option<String>,
    },
    /// Run the examples of the command help and compare their output with the recorded output
    /// (`crates/sc-app/help/examples.json`). Needs `SC_SKY130_HD` (run inside `nix develop`).
    #[command(disable_help_flag = true)]
    HelpExamples(Forward),
    /// Compare a reader with the reference parser of its format.
    #[command(disable_help_flag = true)]
    Oracle(Forward),
    /// Run a benchmark suite: check the inputs and the pinned reference table, optionally load them.
    #[command(disable_help_flag = true)]
    Bench(Forward),
    /// Abstract black-box SRAM views: fit the model, generate LEF and Liberty, run the demo.
    #[command(disable_help_flag = true)]
    Sram(Forward),
    /// The viewer gate: build the tile pyramid of each design of `bench/view.toml`, serve it and
    /// replay the camera route over an injected link, then check the gates G1 to G6. The designs
    /// that run in CI when none is named; Ibex needs `nix develop .#synth`.
    #[command(disable_help_flag = true)]
    ViewBench(Forward),
    /// Fit the capacitance knobs of signal nets (rate and sink stub) per net to a reference
    /// SPEF, and judge the fit on results not used for it.
    #[command(disable_help_flag = true)]
    WireRcFit(Forward),
    /// Compare two SPEF files of one placed design per sink: the resistance of the path from
    /// the driver and the Elmore delay, the estimate over the reference, by sink count.
    #[command(disable_help_flag = true)]
    WireSinks(Forward),
    /// Write the table of the nets of a routed and extracted design that `wire-fit` reads (sinks,
    /// Steiner length, routed length, extracted capacitance), from its checkpoint or from its
    /// SPEF and DEF files.
    #[command(disable_help_flag = true)]
    WireNets(Forward),
    /// Judge the expected wire capacitance of a global route against the extraction of the
    /// routed design, per net class, and write the per-net table.
    #[command(disable_help_flag = true)]
    WireModel(Forward),
    /// Judge the setup slack of the timer with the wire estimate from the extraction tables and
    /// the stored global route against the extraction, and measure its time and memory.
    #[command(disable_help_flag = true)]
    TimerTable(Forward),
    /// The VMs of the gate and of the benchmark: create, delete, ask whether preempted, build the cache image.
    /// Runs in `xtask-cloud`; needs Google application default credentials.
    #[command(disable_help_flag = true)]
    Cloud(Forward),
    /// Show build-cache statistics.
    Cache {
        /// Delete the cargo target directory. The build cache refills it quickly.
        #[arg(long, conflicts_with = "gcroots")]
        clean_target: bool,
        /// Build the fetched libraries with out-links under
        /// `~/.cache/siliconcraft/gcroots`, so nix garbage collection keeps them.
        #[arg(long)]
        gcroots: bool,
        /// With `--gcroots`, also root the ISPD 2005 benchmarks, the contest scripts and Limbo,
        /// which only `nix develop .#bench` needs. CI does not use it.
        #[arg(long, requires = "gcroots")]
        bench: bool,
        /// With `--gcroots`, also root the pinned workers (slang) and the RTL corpus, which
        /// only `nix develop .#synth` needs. CI does not use it.
        #[arg(long, requires = "gcroots")]
        synth: bool,
        /// With `--gcroots`, also root `OpenSTA`, `OpenROAD`, Yosys, the RTL of the
        /// pinned gate-level designs (`.#ibex-src`, `.#common-cells-src`) and the rtl-bench suite
        /// (`.#rtl-bench`), which only `nix develop .#ref` needs, and the shell `.#ref` itself (a
        /// profile `ref-shell`; the first run builds it). CI does not use it.
        #[arg(long = "ref", requires = "gcroots")]
        reference: bool,
    },
}

/// `cargo xtask build-time`.
fn run_build_time(
    target_dir: Option<PathBuf>,
    runs: usize,
    only: Vec<String>,
    out: Option<PathBuf>,
    record: Option<PathBuf>,
) -> Result<()> {
    let root = workspace_root();
    buildtime::run(
        &root,
        &buildtime::Options {
            target_dir: target_dir.unwrap_or_else(|| root.join("target/build-time")),
            runs,
            only,
            out,
            record,
        },
    )
}

/// Runs the command line of the driver.
///
/// # Errors
/// The error of the command.
pub fn run(cli: Cli) -> Result<()> {
    citimes::begin_child();
    let r = run_command(cli);
    citimes::end_child();
    r
}

fn release_worker(action: ReleaseWorker) -> Result<()> {
    let root = workspace_root();
    match action {
        ReleaseWorker::Build { build_dir, jobs } => {
            let dir = build_dir.unwrap_or_else(|| root.join("target/release-worker"));
            release::build(&root, &dir, jobs)
        }
        ReleaseWorker::NoWorker => release::no_worker(&root),
        ReleaseWorker::Check { archive } => release::check(&root, &archive),
        ReleaseWorker::Install { archive } => release::install(&root, &archive),
    }
}

/// The mode of `ci` from its flags (the options exclude each other).
fn ci_mode(flags: [bool; 4], base: Option<String>) -> ci::Mode {
    let [light, recheck, quick, full] = flags;
    if light {
        ci::Mode::Light
    } else if recheck {
        ci::Mode::Recheck
    } else if quick {
        ci::Mode::Quick { base }
    } else if full {
        ci::Mode::Full
    } else {
        ci::Mode::Affected { base }
    }
}

fn run_command(cli: Cli) -> Result<()> {
    check_workspace()?;
    if matches!(cli.command, Command::Ci { .. }) {
        println!("workspace root: {}", workspace_root().display());
    }
    match cli.command {
        Command::Brand(f) => stack::forward("brand", &f.args),
        Command::Ci {
            full,
            light,
            quick,
            recheck,
            base,
            no_test_cache,
            ..
        } => ci::run(
            &ci_mode([light, recheck, quick, full], base),
            !no_test_cache,
        ),
        Command::CiTimes { last, file } => citimes::read(file.as_deref(), last),
        Command::Merge { status: true, .. } => merge::print_status(&std::env::current_dir()?),
        Command::Merge {
            branches,
            dry_run,
            no_wait,
            keep_target,
            target_limit_gib,
            ..
        } => merge::run(
            &std::env::current_dir()?,
            branches,
            dry_run,
            !no_wait,
            keep_target,
            target_limit_gib,
        ),
        Command::LocalCi { rev } => local_ci::run(&std::env::current_dir()?, &rev),
        Command::Layers => layers::check(&workspace_root()),
        Command::BuildTime {
            target_dir,
            runs,
            only,
            out,
            record,
        } => run_build_time(target_dir, runs, only, out, record),
        Command::Ratchet { bless } => ratchet::run(&workspace_root(), bless),
        Command::DataSources => datasources::run(&workspace_root()),
        Command::Lrat { action } => lrat::run(&workspace_root(), action),
        Command::WireFit(options) => wire_fit::run(&options),
        Command::Labels { prune } => labels::sync(&workspace_root(), prune),
        Command::Runner { action } => runner::run(&action),
        Command::Bot { action } => bot::run(&action),
        Command::Lsf(options) => lsf::run(&workspace_root(), &options),
        Command::Worktree { action } => worktree::run(&action),
        Command::ReleaseWorker { action } => release_worker(action),
        Command::ExampleKit { action } => kit::run(&workspace_root(), &action),
        Command::Screenshots { only, out } => screenshots::run(&workspace_root(), only, out),
        Command::Web(options) => web::run(&workspace_root(), &options),
        Command::Examples { bless, only } => {
            examples::run(&workspace_root(), bless, only.as_deref())
        }
        Command::Cache {
            clean_target,
            gcroots,
            bench,
            synth,
            reference,
        } => {
            if gcroots {
                return cache::gcroots(bench, synth, reference);
            }
            if clean_target {
                cache::clean_target(&workspace_root())?;
            }
            cache::stats()
        }
        Command::Coverage(f) => stack::forward("coverage", &f.args),
        Command::Equiv(f) => stack::forward("equiv", &f.args),
        Command::Frontend(f) => stack::forward("frontend", &f.args),
        Command::Fuzz(f) => stack::forward("fuzz", &f.args),
        Command::Docs(f) => stack::forward("docs", &f.args),
        Command::HelpExamples(f) => stack::forward("help-examples", &f.args),
        Command::Oracle(f) => stack::forward("oracle", &f.args),
        Command::Bench(f) => stack::forward("bench", &f.args),
        Command::WireRcFit(f) => stack::forward("wire-rc-fit", &f.args),
        Command::WireSinks(f) => stack::forward("wire-sinks", &f.args),
        Command::WireNets(f) => stack::forward("wire-nets", &f.args),
        Command::WireModel(f) => stack::forward("wire-model", &f.args),
        Command::TimerTable(f) => stack::forward("timer-table", &f.args),
        Command::Sram(f) => stack::forward("sram", &f.args),
        Command::ViewBench(f) => stack::forward("view-bench", &f.args),
        Command::Cloud(f) => stack::forward_to(stack::CLOUD, "cloud", &f.args),
    }
}

/// The names of the forwarded commands that run in `xtask-cloud`.
pub const CLOUD_COMMANDS: [&str; 1] = ["cloud"];

/// The names of the forwarded commands (all packages).
fn all_forwarded() -> Vec<String> {
    Cli::command()
        .get_subcommands()
        .filter(|s| s.get_arguments().any(|a| a.get_id() == "args"))
        .map(|s| s.get_name().to_owned())
        .collect()
}

/// The names of the commands that run in `xtask-stack`.
#[must_use]
pub fn forwarded() -> Vec<String> {
    let mut v = all_forwarded();
    v.retain(|n| !CLOUD_COMMANDS.contains(&n.as_str()));
    v
}

/// The names of the commands that run in `xtask-cloud`.
#[must_use]
pub fn forwarded_cloud() -> Vec<String> {
    let mut v = all_forwarded();
    v.retain(|n| CLOUD_COMMANDS.contains(&n.as_str()));
    v
}

/// The workspace root, found at run time: the nearest folder at or above the current directory
/// whose `Cargo.toml` has a `[workspace]` table. A build in one worktree, reused through a
/// compiler cache in another, must not run against the first one's folder, so nothing here is
/// compiled in. If the current directory is outside a workspace, the folder `cargo run` names at
/// run time in `CARGO_MANIFEST_DIR` is searched the same way.
/// Both binaries call [`check_workspace`] first, so the `.` fallback of this function is never
/// used by a command.
#[must_use]
pub fn workspace_root() -> PathBuf {
    find_workspace().unwrap_or_else(|| PathBuf::from("."))
}

fn find_workspace() -> Option<PathBuf> {
    let from_cwd = std::env::current_dir().ok().and_then(|d| find_root(&d));
    from_cwd.or_else(|| {
        let manifest = std::env::var_os("CARGO_MANIFEST_DIR")?;
        find_root(Path::new(&manifest))
    })
}

/// Fails with a clear message outside the workspace.
///
/// # Errors
/// No workspace is found.
pub fn check_workspace() -> Result<()> {
    find_workspace()
        .map(|_| ())
        .ok_or_else(|| anyhow::anyhow!("no workspace found: run inside the siliconcraft workspace"))
}

/// The nearest folder at or above `dir` whose `Cargo.toml` has a `[workspace]` table.
fn find_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| {
            std::fs::read_to_string(d.join("Cargo.toml"))
                .is_ok_and(|t| t.lines().any(|l| l.trim_end() == "[workspace]"))
        })
        .map(Path::to_path_buf)
}

/// The folder of this package, below the run-time workspace root (tests).
#[cfg(test)]
fn xtask_dir() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| workspace_root().join("xtask"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_modes_conflict() {
        assert!(Cli::try_parse_from(["xtask", "cache", "--gcroots", "--clean-target"]).is_err());
        assert!(Cli::try_parse_from(["xtask", "cache", "--gcroots"]).is_ok());
        assert!(Cli::try_parse_from(["xtask", "cache", "--gcroots", "--bench"]).is_ok());
        assert!(Cli::try_parse_from(["xtask", "cache", "--bench"]).is_err());
        assert!(Cli::try_parse_from(["xtask", "cache", "--gcroots", "--synth"]).is_ok());
        assert!(Cli::try_parse_from(["xtask", "cache", "--synth"]).is_err());
        assert!(Cli::try_parse_from(["xtask", "cache", "--clean-target"]).is_ok());
    }

    #[test]
    fn forwarded_commands_keep_their_arguments_and_help() {
        for line in [
            ["xtask", "bench", "--help"],
            ["xtask", "sram", "fit"],
            ["xtask", "docs", "--x"],
        ] {
            assert!(Cli::try_parse_from(line).is_ok(), "{line:?}");
        }
        assert_eq!(forwarded().len(), 16, "{:?}", forwarded());
    }

    #[test]
    fn root_is_the_directory_the_command_started_in() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("a/b");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        assert_eq!(find_root(&inner).as_deref(), Some(dir.path()));
        assert_eq!(find_root(dir.path()).as_deref(), Some(dir.path()));
        let here = std::env::current_dir().unwrap();
        assert_eq!(workspace_root(), find_root(&here).unwrap());
        assert!(workspace_root().join("xtask/layers.toml").is_file());
    }
}
