//! The CI entry point. The workflow runs only `cargo xtask ci`, so a local run
//! checks exactly what CI checks. The default is `--affected` (see `affected.rs`); `--full`
//! runs the whole workspace; `--quick` is the merge gate (the cheap checks, clippy of
//! the whole workspace, the tests of the changed crates only).
//!
//! Property tests run with the fixed seed `PROPTEST_RNG_SEED=20261025`, so a CI
//! failure repeats locally. To try another seed, run
//! `PROPTEST_RNG_SEED=<number> cargo nextest run --workspace`. Open-ended
//! exploration belongs in `cargo xtask fuzz`.

use std::path::Path;

use anyhow::{Context, Result};

use crate::affected::{self, Selection};
use crate::citimes::{self, Kind};
use crate::{
    cache, cmd, conflict, examples, layers, lints, names, prose, ratchet, stack, testcache,
    trailers, vendor, workflows, workspace_root,
};

/// The fixed seed of property tests in CI.
const PROPTEST_SEED: &str = "20261025";

/// What `cargo xtask ci` checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Everything, the native workstation included.
    Full,
    /// The crates a change touches and their direct dependents (tested), the rest of their
    /// dependents (checked) and the cheap checks.
    Affected { base: Option<String> },
    /// Only the steps that build no workspace crate (`Step::light`): the pull request check on a
    /// hosted runner.
    Light,
    /// The merge gate: the light steps, clippy and rustdoc of the whole workspace and the tests
    /// of the changed crates only (no dependents). A workspace-wide change (`Cargo.lock`, the
    /// toolchain, ...) does not widen the tests; the nightly full run is the net.
    Quick { base: Option<String> },
    /// The light steps, clippy and rustdoc of the whole workspace, no tests: what the merge runs after a
    /// clean rebase onto a moved `origin/main`.
    Recheck,
}

/// Which crates the cargo steps cover.
#[derive(Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every workspace member, the native workstation included.
    Workspace,
    /// The listed crates.
    Packages(Vec<String>),
}

impl Scope {
    fn of(sel: &Selection) -> Self {
        if sel.is_full() {
            Self::Workspace
        } else {
            Self::Packages(sel.crates.iter().cloned().collect())
        }
    }

    /// The crates whose tests run: the changed crates and their direct dependents.
    fn tested(sel: &Selection) -> Self {
        if sel.is_full() {
            Self::Workspace
        } else {
            Self::Packages(sel.tested.iter().cloned().collect())
        }
    }

    fn args(&self) -> Vec<String> {
        match self {
            Self::Workspace => vec!["--workspace".to_owned()],
            Self::Packages(p) => p
                .iter()
                .flat_map(|c| ["-p".to_owned(), c.clone()])
                .collect(),
        }
    }

    fn is_empty(&self) -> bool {
        matches!(self, Self::Packages(p) if p.is_empty())
    }
}

/// `cargo <head> <scope> <tail>`.
fn cargo_scoped(head: &[&str], scope: &Scope, tail: &[&str], env: &[(&str, &str)]) -> Result<()> {
    let mut args: Vec<String> = head.iter().map(|s| (*s).to_owned()).collect();
    args.extend(scope.args());
    args.extend(tail.iter().map(|s| (*s).to_owned()));
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    cmd::run_with("cargo", &refs, None, env)
}

/// Prints why a step does not run.
fn skip(step: &str, why: &str) {
    eprintln!("ci: skip {step}: {why}");
}

/// The checks of the repository's text: files and commit messages.
fn repo_text_checks(root: &Path) -> Result<()> {
    conflict::check(root)?;
    crate::datasources::ci_check(root)?;
    crate::proof::check(root)?;
    trailers::check(root)?;
    vendor::check(root)?;
    names::check(root)?;
    workflows::check(root)
}

/// The selection of this run, with the reasons printed.
fn selection(root: &Path, mode: &Mode) -> Result<Selection> {
    let ws = affected::load(root)?;
    let why = match mode {
        Mode::Full => return Ok(report(affected::full_selection(&ws, vec!["--full".into()]))),
        Mode::Light | Mode::Recheck => unreachable!("this run selects no crate"),
        Mode::Quick { base } => {
            let Some(b) = affected::resolve_base(base.as_deref()) else {
                anyhow::bail!(
                    "no base commit for {} (fetch the full history or pass --base)",
                    base.as_deref().unwrap_or("origin/main")
                );
            };
            let changed = affected::changed_files(&b, &ws)?;
            eprintln!("ci: quick since {b}: {} changed file(s)", changed.len());
            let sel = affected::quick_select(&ws, &changed);
            let list: Vec<&str> = sel.tested.iter().map(String::as_str).collect();
            eprintln!(
                "ci: quick: clippy and rustdoc of the whole workspace, testing {} changed crate(s): {}",
                list.len(),
                list.join(" ")
            );
            return Ok(sel);
        }
        Mode::Affected { base } => {
            if let Some(b) = affected::resolve_base(base.as_deref()) {
                let changed = affected::changed_files(&b, &ws)?;
                eprintln!("ci: affected since {b}: {} changed file(s)", changed.len());
                return Ok(report(affected::select(&ws, &changed)));
            }
            format!(
                "no base commit for {} (fetch the full history or pass --base)",
                base.as_deref().unwrap_or("origin/main")
            )
        }
    };
    Ok(report(affected::full_selection(&ws, vec![why])))
}

fn report(sel: Selection) -> Selection {
    if sel.is_full() {
        eprintln!("ci: full run, whole workspace");
        for w in &sel.full {
            eprintln!("ci:   because {w}");
        }
    } else {
        let list: Vec<&str> = sel.crates.iter().map(String::as_str).collect();
        eprintln!(
            "ci: selected {} crate(s) to check: {}",
            list.len(),
            list.join(" ")
        );
        let tested: Vec<&str> = sel.tested.iter().map(String::as_str).collect();
        eprintln!(
            "ci: testing {} of them (changed and direct dependents): {}",
            tested.len(),
            tested.join(" ")
        );
    }
    sel
}

/// Runs the checks and records the time of each step (`citimes.rs`); the table is printed and
/// the record written also when a step fails.
pub fn run(mode: &Mode, test_cache: bool) -> Result<()> {
    citimes::begin();
    let r = run_steps(mode, test_cache);
    citimes::finish(r.is_ok());
    r
}

/// The steps of a run, in order. The one list: `--light` runs the ones for which `light` is true.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Taplo,
    Rustfmt,
    Clippy,
    Variants,
    Rustdoc,
    Machete,
    Tests,
    Deny,
    Isolated,
    Layers,
    Ratchet,
    Coverage,
    Lints,
    RepoText,
    Prose,
    Guide,
    Help,
    ViewBench,
    Web,
    DocsBuild,
}

impl Step {
    const ALL: [Self; 20] = [
        Self::Taplo,
        Self::Rustfmt,
        Self::Clippy,
        Self::Variants,
        Self::Rustdoc,
        Self::Machete,
        Self::Tests,
        Self::Deny,
        Self::Isolated,
        Self::Layers,
        Self::Ratchet,
        Self::Coverage,
        Self::Lints,
        Self::RepoText,
        Self::Prose,
        Self::Guide,
        Self::Help,
        Self::ViewBench,
        Self::Web,
        Self::DocsBuild,
    ];

    /// Whether `--light` runs the step.
    fn light(self) -> bool {
        !self.builds_workspace()
    }

    /// Whether the step builds or runs a workspace crate (an `sc-*` crate, the stack, the
    /// third-party fork or the docs site).
    fn builds_workspace(self) -> bool {
        matches!(
            self,
            Self::Clippy
                | Self::Variants
                | Self::Rustdoc
                | Self::Tests
                | Self::Isolated
                | Self::Coverage
                | Self::Guide
                | Self::Help
                | Self::ViewBench
                | Self::Web
                | Self::DocsBuild
        )
    }
}

/// The steps that `--light` runs, in order.
fn light_steps() -> Vec<Step> {
    Step::ALL.into_iter().filter(|s| s.light()).collect()
}

/// The steps of a mode, in order. The quick gate leaves out what the nightly run covers; the
/// recheck is the quick gate without the tests, so a rechecked tree never fails the next gate on
/// a lint. Both run rustdoc over the workspace: a link in a crate that did not change breaks
/// when the item it names changes, and the docs build of the push reads the changed crates only.
fn steps_for(mode: &Mode) -> Vec<Step> {
    let all = Step::ALL.into_iter();
    match mode {
        Mode::Light => light_steps(),
        Mode::Recheck => all
            .filter(|s| s.light() || matches!(s, Step::Clippy | Step::Rustdoc))
            .collect(),
        Mode::Quick { .. } => all
            .filter(|s| s.light() || matches!(s, Step::Clippy | Step::Rustdoc | Step::Tests))
            .collect(),
        Mode::Full | Mode::Affected { .. } => all.collect(),
    }
}

fn run_steps(mode: &Mode, test_cache: bool) -> Result<()> {
    let root = workspace_root();
    std::env::set_current_dir(&root)?;
    crate::claim::claim_own(&root)?;
    let light = matches!(mode, Mode::Light);
    let sel = match mode {
        Mode::Light => {
            eprintln!("ci: light run, the steps that build no workspace crate");
            Selection::default()
        }
        Mode::Recheck => {
            eprintln!("ci: recheck, clippy and rustdoc of the whole workspace and the light steps");
            Selection::default()
        }
        _ => selection(&root, mode)?,
    };
    let scope = if matches!(mode, Mode::Quick { .. } | Mode::Recheck) {
        Scope::Workspace
    } else {
        Scope::of(&sel)
    };
    let listed: Vec<String> = sel.crates.iter().cloned().collect();
    citimes::set_selection(
        if light {
            "light"
        } else if matches!(mode, Mode::Quick { .. }) {
            "quick"
        } else if matches!(mode, Mode::Recheck) {
            "recheck"
        } else if sel.is_full() {
            "full"
        } else {
            "affected"
        },
        &listed,
    );
    for step in steps_for(mode) {
        run_step(step, &root, mode, &sel, &scope, test_cache)?;
    }
    if light || matches!(mode, Mode::Recheck) {
        Ok(())
    } else {
        cache::stats()
    }
}

fn run_step(
    step: Step,
    root: &Path,
    mode: &Mode,
    sel: &Selection,
    scope: &Scope,
    cache: bool,
) -> Result<()> {
    let icd = std::env::var("SC_LVP_ICD").ok();
    let seed = test_env(icd.as_deref());
    match step {
        Step::Taplo => cmd::run("taplo", &["fmt", "--check"]),
        Step::Rustfmt => cmd::run("cargo", &["fmt", "--all", "--check"]),
        Step::Clippy => {
            if scope.is_empty() {
                skip("clippy, rustdoc and tests", "no crate is affected");
                return Ok(());
            }
            cargo_scoped(
                &["clippy"],
                scope,
                &[
                    "--all-targets",
                    "--all-features",
                    "--locked",
                    "--",
                    "-D",
                    "warnings",
                ],
                &[],
            )
        }
        Step::Variants => feature_variants(root, sel, &seed, cache),
        Step::Rustdoc => {
            if scope.is_empty() {
                return Ok(());
            }
            cargo_scoped(
                &["doc"],
                scope,
                &["--no-deps", "--document-private-items", "--locked"],
                &[("RUSTDOCFLAGS", "-D warnings")],
            )
        }
        Step::Machete => cmd::run("cargo-machete", &[]),
        Step::Tests => {
            let tested = Scope::tested(sel);
            if tested.is_empty() {
                return Ok(());
            }
            testcache::nextest(root, &tested.args(), &[], &seed, cache, test_profile(sel))
        }
        Step::Deny => dependency_policy(),
        Step::Isolated => isolated_tests(root),
        Step::Layers => citimes::step("layers", Kind::Other, || layers::check(root)),
        Step::Ratchet => citimes::step("ratchet", Kind::Other, || ratchet::check(root)),
        Step::Lints => citimes::step("lints", Kind::Other, || {
            lints::check(root)?;
            lints::manifest_dir(root)
        }),
        Step::RepoText => citimes::step("repository text checks", Kind::Other, || {
            repo_text_checks(root)
        }),
        Step::Prose => citimes::step("docs prose", Kind::Other, || prose::check_sources(root)),
        Step::Coverage
        | Step::Guide
        | Step::Help
        | Step::ViewBench
        | Step::Web
        | Step::DocsBuild => selected_step(step, root, mode, sel),
    }
}

/// The steps that run only when the selection asks for them.
fn selected_step(step: Step, root: &Path, mode: &Mode, sel: &Selection) -> Result<()> {
    match step {
        Step::Coverage => {
            if sel.is_full() || sel.crates.contains("xtask-stack") {
                stack::run("coverage", &[])
            } else {
                skip("parser coverage", "xtask-stack is not affected");
                Ok(())
            }
        }
        Step::Guide => {
            if sel.guide {
                citimes::step("guide examples", Kind::Other, || guide_examples(root))
            } else {
                skip(
                    "guide examples",
                    "no change in the guide pages or the craft-cli closure",
                );
                Ok(())
            }
        }
        Step::Help => {
            if sel.help {
                help_examples()
            } else {
                skip("help examples", "the craft-cli closure is not affected");
                Ok(())
            }
        }
        Step::ViewBench => {
            if view_bench_runs(mode, sel) {
                view_bench()
            } else {
                skip(
                    "view bench",
                    "no --full and no change in sc-tiles or sc-server; the nightly run covers it",
                );
                Ok(())
            }
        }
        Step::Web => {
            if matches!(mode, Mode::Full) || sel.changed.contains("sc-ui") {
                citimes::step("web build check", Kind::Other, || {
                    crate::web::run(
                        root,
                        &crate::web::Options {
                            out: root.join("target/web"),
                            designs: Vec::new(),
                            check: true,
                        },
                    )
                })
            } else {
                skip("web build check", "no --full and no change in sc-ui");
                Ok(())
            }
        }
        Step::DocsBuild => {
            if sel.docs {
                stack::run("docs", &["build"])
            } else {
                skip("docs build", "no change in docs/ or the craft-cli closure");
                Ok(())
            }
        }
        _ => unreachable!("{step:?} is not a selected step"),
    }
}

/// Runs `cargo xtask <task>` in the `synth` shell.
fn in_synth_shell(task: &str) -> Result<()> {
    eprintln!("$ ./dev .#synth cargo xtask {task}");
    cmd::run("./dev", &[".#synth", "cargo", "xtask", task])
}

/// The guide examples run the kit's flows from RTL, which needs the slang worker of the `synth`
/// shell. In another shell the step runs through `./dev .#synth`, as the help examples do.
fn guide_examples(root: &Path) -> Result<()> {
    if std::env::var_os("SC_WORKERS").is_some() {
        return examples::run(root, false, None);
    }
    in_synth_shell("examples")
}

/// The help examples need the slang worker and the equivalence tools, which only the `synth` shell
/// has. In another shell the step runs through `./dev .#synth`, so a stale recorded output
/// fails the gate wherever it runs; the check itself fails on an example it cannot run.
fn help_examples() -> Result<()> {
    if std::env::var_os("SC_WORKERS").is_some() {
        return stack::run("help-examples", &[]);
    }
    in_synth_shell("help-examples")
}

/// The viewer benchmark runs in the explicit full run (nightly) and when the viewer crates
/// themselves change. It takes minutes on an idle host and much longer on a loaded one, so a
/// change upstream of the viewer, or of the benchmark tool, waits for the nightly run.
fn view_bench_runs(mode: &Mode, sel: &affected::Selection) -> bool {
    matches!(mode, Mode::Full)
        || ["sc-tiles", "sc-server"]
            .iter()
            .any(|c| sel.changed.contains(*c))
}

/// The viewer gate on the designs of `bench/view.toml` that run in CI (Ibex). Our synthesis needs
/// the slang worker and the pinned RTL, which only the `synth` shell has, so the step runs
/// through `./dev .#synth` in another shell, like the help examples.
fn view_bench() -> Result<()> {
    if std::env::var_os("SC_WORKERS").is_some() {
        return stack::run("view-bench", &[]);
    }
    in_synth_shell("view-bench")
}

/// The environment of the test runs: the seed of the property tests, `SC_REQUIRE_ADAPTER` (a
/// test that needs an adapter, the render test of `sc-ui`, fails without one), and the software
/// Vulkan adapter of the dev shell for those tests alone (`SC_LVP_ICD` names its file), so that a
/// workstation run from the shell keeps the real GPU.
///
/// It sets no `CI` and no `CARGO_INCREMENTAL`. Cargo turns incremental compilation off when `CI`
/// is set, and the different profile hash made the test run rebuild every workspace crate that
/// the steps without it (`nextest list`, clippy, a build by hand) had built;
/// `CARGO_INCREMENTAL=1` would keep it on, but sccache refuses to compile when it is set.
///
/// nextest runs one test per core at once, each in its own process, so a pool of all cores in
/// each test gives a run the square of the core count in threads. `TEST_THREADS` bounds it; tests
/// that compare thread counts name theirs.
fn test_env(icd: Option<&str>) -> Vec<(&str, &str)> {
    let mut env = vec![
        ("PROPTEST_RNG_SEED", PROPTEST_SEED),
        ("RAYON_NUM_THREADS", TEST_THREADS),
        ("SC_REQUIRE_ADAPTER", "1"),
    ];
    if let Some(p) = icd {
        env.push(("VK_ICD_FILENAMES", p));
    }
    env
}

/// The threads of a pool in a test that names no count.
const TEST_THREADS: &str = "4";

/// The nextest profile of the test steps: the full run (nightly) uses `nightly`, which also runs
/// the slow tests that the default profile leaves out (`.config/nextest.toml`); an affected run
/// keeps `default`.
fn test_profile(sel: &Selection) -> &'static str {
    if sel.is_full() { "nightly" } else { "default" }
}

/// The feature sets of a crate beyond the default one, each a separate cargo feature selection.
/// The full run lints, builds and tests them; an affected run builds them (all targets) when the
/// crate itself changed. One table serves both, so they cannot drift.
///
/// `sc-app`: without default features, and the profiling feature `tracy` (builds the Tracy C++
/// client). `craft-cli`: without the default terminal UI (`siliconcraft run FLOW` then prints plain lines)
/// and `highlight` (syntax colours of RTL snippets, a C grammar), which is off in the
/// scoped run. `siliconcraft` (the program): without the terminal UI and with `tracy`. Every
/// feature is tested in both states. The scoped clippy run lints their code
/// with `--all-features`.
const VARIANTS: [(&str, &[&[&str]]); 3] = [
    (
        "sc-app",
        &[&["--no-default-features"], &["--features", "tracy"]],
    ),
    (
        "craft-cli",
        &[&["--no-default-features"], &["--features", "highlight"]],
    ),
    (
        "siliconcraft",
        &[&["--no-default-features"], &["--features", "tracy"]],
    ),
];

/// The feature variants. The full run: clippy of the no-default builds, the check of the `tracy`
/// builds, the `trace_tracy` test and the tests of the variants. An affected run: one
/// `cargo check --all-targets` per variant of a crate whose own files changed; the full run is
/// the backstop for the tests of the variants.
fn feature_variants(
    root: &Path,
    sel: &Selection,
    seed: &[(&str, &str)],
    cache: bool,
) -> Result<()> {
    if !sel.is_full() {
        for (krate, variants) in VARIANTS {
            if !sel.changed.contains(krate) {
                skip(
                    &format!("feature variants of {krate}"),
                    &format!("feature variants run in the full run; {krate} did not change itself"),
                );
                continue;
            }
            for features in variants {
                let mut args = vec!["check", "-p", krate, "--all-targets", "--locked"];
                args.extend_from_slice(features);
                cmd::run("cargo", &args)?;
            }
        }
        return Ok(());
    }
    for (krate, variants) in VARIANTS {
        for features in variants {
            let mut args = vec!["-p", krate, "--all-targets", "--locked"];
            args.extend_from_slice(features);
            if features.contains(&"--no-default-features") {
                let mut clippy = vec!["clippy"];
                clippy.extend_from_slice(&args);
                clippy.extend_from_slice(&["--", "-D", "warnings"]);
                cmd::run("cargo", &clippy)?;
            } else if features.contains(&"tracy") {
                let mut check = vec!["check", "-p", krate, "--locked"];
                check.extend_from_slice(features);
                cmd::run("cargo", &check)?;
            }
        }
    }
    // The trace test of the tracy build needs the feature, so the plain test run never builds it.
    cmd::run(
        "cargo",
        &[
            "nextest",
            "run",
            "-p",
            "sc-app",
            "--features",
            "tracy",
            "--test",
            "trace_tracy",
            "--locked",
        ],
    )?;
    for (krate, variants) in VARIANTS {
        let scope = ["-p".to_owned(), krate.to_owned()];
        for features in variants.iter().filter(|f| !f.contains(&"tracy")) {
            testcache::nextest(root, &scope, features, seed, cache, test_profile(sel))?;
        }
    }
    Ok(())
}

fn isolated_tests(root: &std::path::Path) -> Result<()> {
    for features in [&[][..], &["--features", "command_line"][..]] {
        let mut args = vec![
            "nextest",
            "run",
            "-p",
            "craft-api",
            "--no-default-features",
            "--locked",
        ];
        args.extend_from_slice(features);
        cmd::run_with(
            "cargo",
            &args,
            None,
            &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
        )?;
    }
    rayon_runtime_tests(root)
}
fn rayon_runtime_tests(root: &std::path::Path) -> Result<()> {
    let target = root.join("target");
    cmd::run_with(
        "cargo",
        &[
            "nextest",
            "run",
            "--manifest-path",
            "third-party/rayon-core/Cargo.toml",
            "--target-dir",
            target
                .to_str()
                .context("workspace target path is not UTF-8")?,
            "--lib",
            "--locked",
            "--test-threads",
            "1",
            "sleep::allocation_tests::sleep_condvars_are_initialized_before_dispatch",
        ],
        None,
        &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
    )
}
fn dependency_policy() -> Result<()> {
    cmd::run("cargo", &["deny", "--locked", "check"])?;
    cmd::run(
        "cargo",
        &[
            "deny",
            "--manifest-path",
            "third-party/rayon-core/Cargo.toml",
            "--locked",
            "check",
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mutation controls of `craft-model` run in the nextest step: the crate names
    /// itself as a dev-dependency with the feature, so its test builds have it on, and
    /// `tests/it/mutations.rs` does not compile without it. The full run covers the whole
    /// workspace, an affected run every selected crate.
    #[test]
    fn ci_runs_mutation_controls() {
        assert_eq!(Scope::Workspace.args(), ["--workspace"]);
        let manifest = include_str!("../../crates/craft-model/Cargo.toml");
        let dev = manifest
            .split("[dev-dependencies]")
            .nth(1)
            .unwrap_or_default();
        assert!(
            dev.lines().any(|l| l.starts_with("craft-model")
                && l.contains("features = [")
                && l.contains("\"mutation-controls\"")),
            "the self dev-dependency that turns on mutation-controls is missing"
        );
    }

    /// The light list is the full list minus the steps that build a workspace crate. The
    /// expected lists are written out, so moving a step across fails here.
    #[test]
    fn the_light_steps_are_a_subset_that_builds_no_workspace_crate() {
        use Step::*;
        assert_eq!(
            light_steps(),
            [
                Taplo, Rustfmt, Machete, Deny, Layers, Ratchet, Lints, RepoText, Prose
            ]
        );
        assert_eq!(
            steps_for(&Mode::Recheck),
            [
                Taplo, Rustfmt, Clippy, Rustdoc, Machete, Deny, Layers, Ratchet, Lints, RepoText,
                Prose
            ]
        );
        let quick = steps_for(&Mode::Quick { base: None });
        assert_eq!(
            quick,
            [
                Taplo, Rustfmt, Clippy, Rustdoc, Machete, Tests, Deny, Layers, Ratchet, Lints,
                RepoText, Prose
            ]
        );
        assert_eq!(steps_for(&Mode::Full), Step::ALL);
        for s in light_steps() {
            assert!(
                Step::ALL.contains(&s),
                "{s:?} is not a step of the full run"
            );
        }
        for s in [
            Clippy, Variants, Rustdoc, Tests, Isolated, Coverage, Guide, Help, ViewBench, Web,
            DocsBuild,
        ] {
            assert!(!s.light(), "{s:?} builds workspace crates");
            assert!(s.builds_workspace(), "{s:?}");
        }
        assert_eq!(
            Step::ALL.len(),
            light_steps().len() + Step::ALL.iter().filter(|s| s.builds_workspace()).count()
        );
    }

    #[test]
    fn tooling_scope_passes_headless_packages_not_workspace() {
        let ws = affected::Workspace {
            packages: [
                "craft-core",
                "sc-ui",
                "sc-render",
                "craft-ui-adapter",
                "xtask",
            ]
            .into_iter()
            .map(|name| affected::Package {
                name: name.into(),
                dir: format!("crates/{name}"),
                deps: vec![],
                dev_deps: vec![],
            })
            .collect(),
            external_inputs: vec![],
        };
        let tooling = affected::select(&ws, &["xtask/src/ci.rs".into()]);
        assert_eq!(
            Scope::of(&tooling).args(),
            ["-p", "craft-core", "-p", "xtask"]
        );
        let combined = affected::select(
            &ws,
            &["xtask/src/ci.rs".into(), "crates/sc-ui/src/lib.rs".into()],
        );
        assert_eq!(
            Scope::of(&combined).args(),
            ["-p", "craft-core", "-p", "sc-ui", "-p", "xtask"]
        );
        assert_eq!(
            Scope::of(&affected::full_selection(&ws, vec!["--full".into()])).args(),
            ["--workspace"]
        );
        assert_eq!(
            Scope::of(&affected::select(&ws, &["Cargo.lock".into()])).args(),
            ["--workspace"]
        );
    }

    #[test]
    fn scope_follows_the_selection() {
        let ws = affected::Workspace::default();
        let full = affected::full_selection(&ws, vec!["x".into()]);
        assert_eq!(Scope::of(&full), Scope::Workspace);
        let part = Selection {
            crates: ["a".to_owned(), "b".to_owned()].into(),
            ..Selection::default()
        };
        assert_eq!(Scope::of(&part).args(), ["-p", "a", "-p", "b"]);
        assert!(Scope::of(&Selection::default()).is_empty());
    }

    #[test]
    fn the_test_scope_is_the_tested_set_not_the_checked_set() {
        let sel = Selection {
            changed: ["a".to_owned()].into(),
            tested: ["a".to_owned(), "b".to_owned()].into(),
            crates: ["a".to_owned(), "b".to_owned(), "c".to_owned()].into(),
            ..Selection::default()
        };
        assert_eq!(Scope::tested(&sel).args(), ["-p", "a", "-p", "b"]);
        assert_eq!(Scope::of(&sel).args(), ["-p", "a", "-p", "b", "-p", "c"]);
        let ws = affected::Workspace::default();
        let full = affected::full_selection(&ws, vec!["x".into()]);
        assert_eq!(Scope::tested(&full), Scope::Workspace);
    }

    #[test]
    fn the_variant_table_names_the_feature_sets_of_the_crates() {
        let table: Vec<(&str, usize)> = VARIANTS.iter().map(|(c, v)| (*c, v.len())).collect();
        assert_eq!(
            table,
            [("sc-app", 2), ("craft-cli", 2), ("siliconcraft", 2)]
        );
        assert!(VARIANTS[1].1.contains(&&["--features", "highlight"][..]));
    }

    /// The full run passes the nightly profile to the test steps, so the slow tests run; an
    /// affected run keeps the default profile. The profile names a section of the config.
    #[test]
    fn the_view_bench_runs_nightly_and_for_viewer_changes_only() {
        let ws = affected::Workspace::default();
        let affected = Mode::Affected { base: None };
        let full = affected::full_selection(&ws, vec!["--full".into()]);
        assert!(view_bench_runs(&Mode::Full, &full));
        assert!(
            !view_bench_runs(&affected, &full),
            "a full selection from a changed file"
        );
        let mut viewer = affected::Selection::default();
        viewer.changed.insert("sc-server".into());
        assert!(view_bench_runs(&affected, &viewer));
        let mut upstream = affected::Selection::default();
        upstream.changed.insert("craft-db".into());
        upstream.crates.insert("sc-server".into());
        assert!(!view_bench_runs(&affected, &upstream));
    }

    #[test]
    fn the_full_run_tests_with_the_nightly_profile() {
        let ws = affected::Workspace::default();
        let full = affected::full_selection(&ws, vec!["--full".into()]);
        assert!(full.is_full());
        assert_eq!(test_profile(&full), "nightly");
        let part = Selection {
            crates: ["a".to_owned()].into(),
            ..Selection::default()
        };
        assert!(!part.is_full());
        assert_eq!(test_profile(&part), "default");
        let cfg =
            std::fs::read_to_string(crate::workspace_root().join(".config/nextest.toml")).unwrap();
        for p in [test_profile(&full), test_profile(&part)] {
            assert!(cfg.contains(&format!("[profile.{p}")), "{p}");
        }
    }

    #[test]
    fn the_test_run_sets_neither_ci_nor_incremental() {
        let env = test_env(None);
        assert!(env.contains(&("SC_REQUIRE_ADAPTER", "1")));
        assert!(env.contains(&("RAYON_NUM_THREADS", TEST_THREADS)));
        for key in ["CI", "CARGO_INCREMENTAL"] {
            assert!(!env.iter().any(|(k, _)| *k == key), "{key}");
        }
    }
}
