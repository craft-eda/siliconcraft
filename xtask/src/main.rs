//! Repository helpers. Every helper lives here so that no shell or Python
//! scripts are needed: `cargo xtask <command>`.

mod affected;
mod bench;
mod cache;
mod capabilities;
mod ci;
mod cite;
mod cmd;
mod codelinks;
#[cfg(test)]
mod codes;
mod conflict;
mod corpus;
mod coverage;
mod def_roundtrip;
mod docs;
mod equiv;
mod examples;
mod frontend;
mod fuzz;
mod fuzz_synth;
mod help_examples;
mod labels;
mod layers;
mod lints;
mod mdtext;
mod oracle;
mod place;
mod pulp;
mod ref_designs;
mod ref_synth;
mod reference;
mod runner;
mod sat_budget;
mod sec;
mod slang_settings;
mod spef_roundtrip;
mod sram;
mod stats;
mod synth_area;
mod timing;
mod trailers;

/// The counting allocator for the memory measurement of `bench timing`; off outside it.
#[global_allocator]
static ALLOC: sc_alloc_probe::Live = sc_alloc_probe::Live::new();

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand};

#[derive(Parser)]
#[command(about = "SiliconCraft repository helpers")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the CI checks: format, lint, test, licences, layering, docs build. By default only
    /// the crates a change touches and their dependents (`--affected`).
    Ci {
        /// Select by the changed files (the default).
        #[arg(long, conflicts_with = "full")]
        affected: bool,
        /// Run every check on the whole workspace, the native workstation included.
        #[arg(long)]
        full: bool,
        /// The base of the change: the merge base with this ref (default `origin/main`).
        #[arg(long, conflicts_with = "full")]
        base: Option<String>,
    },
    /// Print the parser coverage per format. Fails if an inventory entry has no construct row
    /// or a construct row has no inventory entry.
    Coverage,
    /// Capture the native workstation with fresh fixture state.
    UiReview {
        #[arg(long)]
        output: PathBuf,
        #[arg(long, default_value_t = 1512)]
        width: u32,
        #[arg(long, default_value_t = 982)]
        height: u32,
        #[arg(long, default_value = "default")]
        panel: String,
        /// Optional JSON pointer and text events.
        #[arg(long)]
        input: Option<String>,
        #[arg(long, default_value = "default")]
        brightness: String,
        #[arg(long, default_value = "native")]
        system_theme: String,
        #[arg(long)]
        settings: Option<PathBuf>,
    },
    /// Check crate dependencies against the layer table in `xtask/layers.toml`.
    Layers,
    /// Sync GitHub labels with `.github/labels.tsv`.
    Labels {
        /// Also delete labels that are not in the file.
        #[arg(long)]
        prune: bool,
    },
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
    /// Manage the self-hosted CI runner on this machine.
    Runner {
        #[command(subcommand)]
        action: runner::Action,
    },
    /// Generate, build or serve the documentation site in `docs/site`.
    Docs {
        #[command(subcommand)]
        action: Option<docs::Action>,
    },
    /// Run the examples of the guide pages and compare their output with the page. Needs
    /// `SC_SKY130_HD` (run inside `nix develop`).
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
    HelpExamples {
        /// Record the output instead of failing on a difference.
        #[arg(long)]
        bless: bool,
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
    /// Show build-cache statistics.
    Cache {
        /// Delete the cargo target directory. sccache refills it quickly.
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
        /// With `--gcroots`, also root `OpenSTA`, `OpenROAD`, Yosys, kepler-formal, the RTL of the
        /// pinned gate-level designs (`.#ibex-src`, `.#common-cells-src`) and the PULP suite
        /// (`.#pulp-bench`), which only `nix develop .#ref` needs. CI does not use it.
        #[arg(long = "ref", requires = "gcroots")]
        reference: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if matches!(cli.command, Command::Ci { .. }) {
        println!("workspace root: {}", workspace_root_path().display());
    }
    match cli.command {
        Command::Ci { full, base, .. } => ci::run(&if full {
            ci::Mode::Full
        } else {
            ci::Mode::Affected { base }
        }),
        Command::Coverage => coverage::run(),
        Command::UiReview {
            output,
            width,
            height,
            panel,
            input,
            brightness,
            system_theme,
            settings,
        } => {
            let output = output
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("Output path must be UTF-8"))?;
            let settings = settings
                .as_deref()
                .map(|path| {
                    path.to_str()
                        .ok_or_else(|| anyhow::anyhow!("Settings path must be UTF-8"))
                })
                .transpose()?;
            cmd::run(
                "cargo",
                &[
                    "run",
                    "-p",
                    "sc-ui",
                    "--example",
                    "review",
                    "--",
                    output,
                    &width.to_string(),
                    &height.to_string(),
                    &panel,
                    input.as_deref().unwrap_or("[]"),
                    &brightness,
                    &system_theme,
                    settings.unwrap_or(""),
                ],
            )
        }
        Command::Layers => layers::check(&workspace_root()),
        Command::Labels { prune } => labels::sync(&workspace_root(), prune),
        Command::Equiv { action } => equiv::run(&workspace_root(), &action),
        Command::Frontend { action } => frontend::run(&workspace_root(), &action),
        Command::Fuzz {
            target,
            seconds,
            seed,
            flow,
        } => fuzz::run(target, seconds, seed, flow),
        Command::Runner { action } => runner::run(&action),
        Command::Docs { action } => docs::run(
            &workspace_root(),
            action.unwrap_or_default(),
            &Cli::command(),
        ),
        Command::Examples { bless, only } => {
            examples::run(&workspace_root(), bless, only.as_deref())
        }
        Command::HelpExamples { bless } => help_examples::run(&workspace_root(), bless),
        Command::Oracle { format } => oracle::run(&workspace_root(), &format),
        Command::Ispd2005Stats => stats::run(),
        Command::Bench { suite } => bench::run(&workspace_root(), &suite),
        Command::SatBudget { out } => sat_budget::run(
            &out.unwrap_or_else(|| workspace_root().join(".scratch/experiments/sat-budget")),
        ),
        Command::Sram { action } => sram::run(&workspace_root(), &action),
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
    }
}

/// The workspace root, found at run time. A compile-time path would be wrong when a cached build
/// (sccache) was compiled in another checkout.
fn workspace_root() -> PathBuf {
    workspace_root_path().to_path_buf()
}

/// The workspace root as a borrowed path, looked up once from the current directory.
fn workspace_root_path() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let found = std::env::current_dir()
            .map_err(anyhow::Error::from)
            .and_then(|cwd| find_workspace_root(&cwd));
        match found {
            Ok(root) => root,
            Err(e) => {
                eprintln!("error: {e:#}");
                std::process::exit(1);
            }
        }
    })
}

/// The directory of the xtask crate, below the run-time workspace root.
#[cfg(test)]
fn xtask_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| workspace_root_path().join("xtask"))
}

/// Walks up from `start` to the first `Cargo.toml` with a `[workspace]` table.
fn find_workspace_root(start: &Path) -> Result<PathBuf> {
    for dir in start.ancestors() {
        let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml")) else {
            continue;
        };
        if text
            .parse::<toml::Table>()
            .is_ok_and(|t| t.contains_key("workspace"))
        {
            return Ok(dir.to_path_buf());
        }
    }
    anyhow::bail!(
        "no Cargo.toml with a [workspace] table in {} or its parents; run cargo xtask inside the siliconcraft checkout",
        start.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_found_from_a_nested_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        let member = root.join("a");
        let nested = member.join("b/c");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"a\"\n").unwrap();
        assert_eq!(find_workspace_root(&nested).unwrap(), root);
        assert_eq!(find_workspace_root(&root).unwrap(), root);
    }

    #[test]
    fn root_of_this_checkout_is_the_parent_of_the_working_directory() {
        // Tests run in the xtask crate directory, one level below the workspace.
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(workspace_root_path(), cwd.parent().unwrap());
        assert_eq!(xtask_dir(), cwd);
    }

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
}
