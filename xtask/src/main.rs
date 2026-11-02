//! Repository helpers. Every helper lives here so that no shell or Python
//! scripts are needed: `cargo xtask <command>`.

mod affected;
mod bench;
mod brand;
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
mod view;
mod view_metrics;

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
    /// Render the supplied brand artwork without changing its colours or proportions.
    Brand {
        #[command(subcommand)]
        action: brand::Action,
    },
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
        /// Open a real local checkpoint instead of the explicit sample.
        #[arg(long, conflicts_with_all = ["empty","settings"])]
        checkpoint: Option<PathBuf>,
        #[arg(long, requires = "checkpoint")]
        sc: Option<PathBuf>,
        /// Verify the maintained 20-instance source checkpoint before capture.
        #[arg(long, requires = "checkpoint")]
        verify_local: bool,
        /// Verify a source cell using actual native canvas press and release frames.
        #[arg(long, requires_all=["checkpoint","sc"], conflicts_with_all=["verify_net","verify_console","verify_live","live","input","verify_existing"])]
        verify_click: bool,
        /// Verify two independent source cells across one actual wheel zoom.
        #[arg(long, requires_all=["verify_click","expectations","checkpoint","sc"])]
        verify_click_zoom: bool,
        /// Verify the source checkpoint and capture its real clock-net inspection.
        #[arg(long, requires = "checkpoint")]
        verify_net: bool,
        /// Open a persistent local live session using an explicit fresh Work directory.
        #[arg(long, requires_all = ["checkpoint", "command_run"], conflicts_with_all = ["verify_local", "verify_net", "expectations", "verify_existing"])]
        live: bool,
        #[arg(long, requires = "live")]
        command_run: Option<PathBuf>,
        /// Verify actual accepted commands, paused observations and promoted source geometry.
        #[arg(long, requires = "live")]
        verify_live: bool,
        /// Capture a truthful intermediate state in the maintained live acceptance.
        #[arg(long,requires="verify_live",value_parser=["ready","paused","unavailable","failed","open"],default_value="ready")]
        live_state: String,
        /// Drive the actual connected Console editor and verify its native result.
        #[arg(long, requires_all=["checkpoint","sc","console_state"], conflicts_with_all=["verify_local","verify_net","verify_live","expectations","verify_existing","input"])]
        verify_console: bool,
        #[arg(long, requires="verify_console", value_parser=["help","commands","query","metrics-report","readonly-refusal","busy","paused","finishing","observations","observations-gap","observations-console"], requires_ifs=[("paused","live"),("observations","live"),("observations-gap","live"),("observations-console","live")])]
        console_state: Option<String>,
        /// Match independently derived checkpoint expectations before native capture.
        #[arg(long,requires="checkpoint",conflicts_with_all=["verify_local","verify_net","verify_existing"])]
        expectations: Option<PathBuf>,
        /// Capture the end-user empty startup surface.
        #[arg(long, conflicts_with = "settings")]
        empty: bool,
        /// Compare an existing capture PNG with its recorded raw outline evidence; opens no window.
        #[arg(long,conflicts_with_all=["checkpoint","sc","verify_local","verify_net","empty","input","settings"])]
        verify_existing: bool,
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

#[allow(
    clippy::too_many_lines,
    reason = "one match dispatches the repository helper commands"
)]
fn main() -> Result<()> {
    let cli = Cli::parse();
    validate_review_options(&cli.command)?;
    if matches!(cli.command, Command::Ci { .. }) {
        println!("workspace root: {}", workspace_root_path().display());
    }
    match cli.command {
        Command::Brand { action } => brand::run(action),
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
            checkpoint,
            sc,
            verify_local,
            verify_click,
            verify_click_zoom,
            verify_net,
            live,
            command_run,
            verify_live,
            live_state,
            verify_console,
            console_state,
            expectations,
            empty,
            verify_existing,
        } => {
            let output = output
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("Output path must be UTF-8"))?;
            if verify_existing {
                return cmd::run(
                    "cargo",
                    &[
                        "run",
                        "-p",
                        "sc-ui",
                        "--example",
                        "review",
                        "--",
                        "--verify-existing",
                        output,
                    ],
                );
            }
            let settings = review_path(settings.as_deref(), "Settings")?;
            let checkpoint = review_path(checkpoint.as_deref(), "Checkpoint")?;
            let sc = review_path(sc.as_deref(), "Executable")?;
            let expectations = review_path(expectations.as_deref(), "Source expectations")?;
            let command_run_arg = review_path(command_run.as_deref(), "Work directory")?;
            let width_arg = width.to_string();
            let height_arg = height.to_string();
            let mut review_args = vec![
                "run",
                "-p",
                "sc-ui",
                "--example",
                "review",
                "--",
                output,
                &width_arg,
                &height_arg,
                &panel,
                input.as_deref().unwrap_or("[]"),
                &brightness,
                &system_theme,
                settings.unwrap_or(""),
                checkpoint.unwrap_or(""),
                sc.unwrap_or(""),
                if verify_net {
                    "net"
                } else if verify_local {
                    "verify"
                } else {
                    ""
                },
                if empty { "empty" } else { "" },
                expectations.unwrap_or(""),
                if live { "live" } else { "" },
                command_run_arg.unwrap_or(""),
                if verify_live { "verify-live" } else { "" },
                &live_state,
                if verify_console { "verify-console" } else { "" },
                console_state.as_deref().unwrap_or(""),
            ];
            if verify_click {
                review_args.push(if verify_click_zoom {
                    "verify-click-zoom"
                } else {
                    "verify-click"
                });
            }
            cmd::run("cargo", &review_args)?;
            if verify_live {
                view::verify_live_capture(
                    std::path::Path::new(output),
                    command_run
                        .as_deref()
                        .ok_or_else(|| anyhow::anyhow!("Missing Work directory"))?,
                )?;
            }
            if verify_console {
                view::verify_console_capture(std::path::Path::new(output), command_run.as_deref())?;
            }
            Ok(())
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

fn validate_review_options(command: &Command) -> Result<()> {
    if let Command::UiReview {
        verify_click: true,
        verify_local: false,
        expectations: None,
        ..
    } = command
    {
        anyhow::bail!("Click review requires --verify-local or --expectations");
    }
    if let Command::UiReview {
        live: true,
        console_state: Some(state),
        ..
    } = command
        && state == "readonly-refusal"
    {
        anyhow::bail!("Console readonly-refusal review requires a read-only checkpoint session");
    }
    Ok(())
}

/// The workspace root: the parent of the xtask crate.
fn review_path<'a>(path: Option<&'a std::path::Path>, kind: &str) -> Result<Option<&'a str>> {
    path.map(|path| {
        path.to_str()
            .ok_or_else(|| anyhow::anyhow!("{kind} path must be UTF-8"))
    })
    .transpose()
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
    fn native_review_click_requires_independent_source_and_matching_executable() {
        let parse = |extra: &[&str]| {
            let mut args = vec!["xtask", "ui-review", "--output", "/tmp/click.png"];
            args.extend_from_slice(extra);
            Cli::try_parse_from(args).and_then(|cli| {
                validate_review_options(&cli.command).map_err(|error| {
                    clap::Error::raw(clap::error::ErrorKind::ArgumentConflict, error)
                })?;
                Ok(cli)
            })
        };
        for mode in ["--verify-local", "--expectations"] {
            let mut args = vec![
                "--checkpoint",
                "source",
                "--sc",
                "matching",
                "--verify-click",
                mode,
            ];
            if mode == "--expectations" {
                args.push("expected.json");
            }
            assert!(
                parse(&args).is_ok(),
                "compatible click mode rejected: {mode}"
            );
            for conflict in ["--input", "--verify-net", "--verify-existing"] {
                let mut incompatible = args.clone();
                incompatible.push(conflict);
                if conflict == "--input" {
                    incompatible.push("[]");
                }
                assert!(parse(&incompatible).is_err(), "accepted {conflict}");
            }
        }
        for args in [
            vec!["--verify-click"],
            vec![
                "--verify-click",
                "--checkpoint",
                "source",
                "--sc",
                "matching",
            ],
            vec!["--verify-click", "--checkpoint", "source", "--verify-local"],
        ] {
            assert!(
                parse(&args).is_err(),
                "accepted incomplete click source: {args:?}"
            );
        }
    }
    #[test]
    fn native_review_zoom_requires_click_and_two_cell_expectation_mode() {
        let base = [
            "xtask",
            "ui-review",
            "--output",
            "/tmp/zoom.png",
            "--checkpoint",
            "source",
            "--sc",
            "matching",
            "--expectations",
            "expected.json",
            "--verify-click",
            "--verify-click-zoom",
        ];
        assert!(Cli::try_parse_from(base).is_ok());
        for missing in ["--verify-click", "--expectations"] {
            let args: Vec<_> = base
                .into_iter()
                .filter(|arg| {
                    *arg != missing && !(missing == "--expectations" && *arg == "expected.json")
                })
                .collect();
            assert!(
                Cli::try_parse_from(args).is_err(),
                "accepted missing {missing}"
            );
        }
    }
    #[test]
    fn native_review_observations_require_owned_live_source() {
        for state in ["observations", "observations-gap"] {
            let base = [
                "xtask",
                "ui-review",
                "--output",
                "/tmp/observations.png",
                "--checkpoint",
                "source",
                "--sc",
                "matching-sc",
                "--verify-console",
                "--console-state",
                state,
            ];
            assert!(Cli::try_parse_from(base).is_err());
            assert!(
                Cli::try_parse_from(base.into_iter().chain([
                    "--live",
                    "--command-run",
                    "fresh-work"
                ]))
                .is_ok()
            );
        }
    }
    #[test]
    fn native_review_readonly_refusal_rejects_live_source() {
        for state in ["readonly-refusal", "busy", "paused"] {
            let cli = Cli::try_parse_from([
                "xtask",
                "ui-review",
                "--output",
                "/tmp/console.png",
                "--checkpoint",
                "source",
                "--sc",
                "matching-sc",
                "--live",
                "--command-run",
                "fresh-work",
                "--verify-console",
                "--console-state",
                state,
            ])
            .unwrap();
            let result = validate_review_options(&cli.command);
            if state == "readonly-refusal" {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "Console readonly-refusal review requires a read-only checkpoint session"
                );
            } else {
                result.unwrap();
            }
        }
    }
    #[test]
    fn native_review_console_source_options() {
        let base = ["xtask", "ui-review", "--output", "/tmp/console.png"];
        let parse =
            |extra: &[&str]| Cli::try_parse_from(base.into_iter().chain(extra.iter().copied()));
        assert!(
            parse(&[
                "--checkpoint",
                "source",
                "--sc",
                "matching-sc",
                "--verify-console",
                "--console-state",
                "metrics-report"
            ])
            .is_ok()
        );
        assert!(
            parse(&[
                "--checkpoint",
                "source",
                "--sc",
                "matching-sc",
                "--verify-console",
                "--console-state",
                "query"
            ])
            .is_ok()
        );
        for args in [
            vec!["--verify-console"],
            vec!["--console-state", "query"],
            vec![
                "--checkpoint",
                "source",
                "--verify-console",
                "--console-state",
                "query",
            ],
            vec![
                "--checkpoint",
                "source",
                "--sc",
                "matching-sc",
                "--verify-console",
                "--console-state",
                "unknown",
            ],
        ] {
            assert!(parse(&args).is_err());
        }
        assert!(
            parse(&[
                "--checkpoint",
                "source",
                "--sc",
                "matching-sc",
                "--live",
                "--command-run",
                "fresh-work",
                "--verify-console",
                "--console-state",
                "paused"
            ])
            .is_ok()
        );
        assert!(
            parse(&[
                "--checkpoint",
                "source",
                "--sc",
                "matching-sc",
                "--verify-console",
                "--console-state",
                "query",
                "--verify-local"
            ])
            .is_err()
        );
    }
    #[test]
    fn native_review_source_options_cannot_silently_fall_back_to_samples() {
        let base = ["xtask", "ui-review", "--output", "/tmp/capture.png"];
        let parse =
            |extra: &[&str]| Cli::try_parse_from(base.into_iter().chain(extra.iter().copied()));
        assert!(
            parse(&[
                "--checkpoint",
                "/a b/place.sckpt",
                "--sc",
                "/a b/sc",
                "--verify-local"
            ])
            .is_ok()
        );
        assert!(parse(&["--verify-local"]).is_err());
        assert!(
            parse(&[
                "--checkpoint",
                "x",
                "--live",
                "--command-run",
                "new work",
                "--verify-live"
            ])
            .is_ok()
        );
        assert!(parse(&["--checkpoint", "x", "--live"]).is_err());
        assert!(parse(&["--checkpoint", "x", "--command-run", "work"]).is_err());
        assert!(parse(&["--verify-live"]).is_err());
        assert!(parse(&["--checkpoint", "x", "--verify-net"]).is_ok());
        assert!(parse(&["--verify-net"]).is_err());
        assert!(parse(&["--checkpoint", "x", "--empty"]).is_err());
        assert!(parse(&["--sc", "x"]).is_err());
        assert!(parse(&["--checkpoint", "x", "--settings", "preferences.json"]).is_err());
        assert!(parse(&["--empty", "--settings", "preferences.json"]).is_err());
        assert!(parse(&["--verify-existing"]).is_ok());
        assert!(parse(&["--verify-existing", "--checkpoint", "x"]).is_err());
        assert!(parse(&["--checkpoint", "x", "--expectations", "source.json"]).is_ok());
        assert!(parse(&["--expectations", "source.json"]).is_err());
        assert!(
            parse(&[
                "--checkpoint",
                "x",
                "--expectations",
                "source.json",
                "--verify-local"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--checkpoint",
                "x",
                "--expectations",
                "source.json",
                "--verify-net"
            ])
            .is_err()
        );
    }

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
