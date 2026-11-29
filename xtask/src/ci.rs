//! The CI entry point. The workflow runs only `cargo xtask ci`, so a local run
//! checks exactly what CI checks. The default is `--affected` (see `affected.rs`); `--full`
//! runs the whole workspace.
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
    cache, cmd, conflict, examples, layers, lints, ratchet, stack, testcache, trailers,
    workspace_root,
};

/// The fixed seed of property tests in CI.
const PROPTEST_SEED: &str = "20261025";

/// What `cargo xtask ci` checks.
pub enum Mode {
    /// Everything, the native workstation included.
    Full,
    /// The crates a change touches, their dependents and the cheap checks.
    Affected { base: Option<String> },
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
    trailers::check(root)
}

/// The selection of this run, with the reasons printed.
fn selection(root: &Path, mode: &Mode) -> Result<Selection> {
    let ws = affected::load(root)?;
    let why = match mode {
        Mode::Full => return Ok(report(affected::full_selection(&ws, vec!["--full".into()]))),
        Mode::Affected { base } => {
            if let Some(b) = affected::resolve_base(base.as_deref()) {
                let changed = affected::changed_files(&b)?;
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
        eprintln!("ci: selected {} crate(s): {}", list.len(), list.join(" "));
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

fn run_steps(mode: &Mode, test_cache: bool) -> Result<()> {
    let root = workspace_root();
    std::env::set_current_dir(&root)?;
    crate::claim::claim_own(&root)?;
    let sel = selection(&root, mode)?;
    let scope = Scope::of(&sel);
    let listed: Vec<String> = sel.crates.iter().cloned().collect();
    citimes::set_selection(if sel.is_full() { "full" } else { "affected" }, &listed);
    cmd::run("taplo", &["fmt", "--check"])?;
    cmd::run("cargo", &["fmt", "--all", "--check"])?;
    cargo_checks(&root, &sel, &scope, test_cache)?;
    dependency_policy()?;
    isolated_tests(&root)?;
    citimes::step("layers", Kind::Other, || layers::check(&root))?;
    citimes::step("ratchet", Kind::Other, || ratchet::check(&root))?;
    if sel.is_full() || sel.crates.contains("xtask-stack") {
        stack::run("coverage", &[])?;
    } else {
        skip("parser coverage", "xtask-stack is not affected");
    }
    citimes::step("lints", Kind::Other, || {
        lints::check(&root)?;
        lints::manifest_dir(&root)
    })?;
    citimes::step("repository text checks", Kind::Other, || {
        repo_text_checks(&root)
    })?;
    if sel.guide {
        citimes::step("guide examples", Kind::Other, || {
            examples::run(&root, false, None)
        })?;
    } else {
        skip(
            "guide examples",
            "no change in the guide pages or the sc-cli closure",
        );
    }
    if sel.help {
        help_examples()?;
    } else {
        skip("help examples", "the sc-cli closure is not affected");
    }
    if sel.is_full()
        || ["sc-tiles", "sc-server", "xtask-stack"]
            .iter()
            .any(|c| sel.crates.contains(*c))
    {
        view_bench()?;
    } else {
        skip(
            "view bench",
            "sc-tiles, sc-server and xtask-stack are not affected",
        );
    }
    if sel.docs {
        stack::run("docs", &["build"])?;
    } else {
        skip("docs build", "no change in docs/ or the sc-cli closure");
    }
    cache::stats()
}

/// The help examples need the slang worker and the equivalence tools, which only the `synth` shell
/// has. In another shell the step runs through `nix develop .#synth`, so a stale recorded output
/// fails the gate wherever it runs; the check itself fails on an example it cannot run.
fn help_examples() -> Result<()> {
    if std::env::var_os("SC_WORKERS").is_some() {
        return stack::run("help-examples", &[]);
    }
    eprintln!("$ nix develop .#synth -c cargo xtask help-examples");
    cmd::run(
        "nix",
        &[
            "develop",
            ".#synth",
            "-c",
            "cargo",
            "xtask",
            "help-examples",
        ],
    )
}

/// The viewer gate on the designs of `bench/view.toml` that run in CI (Ibex). Our synthesis needs
/// the slang worker and the pinned RTL, which only the `synth` shell has, so the step runs
/// through `nix develop .#synth` in another shell, like the help examples.
fn view_bench() -> Result<()> {
    if std::env::var_os("SC_WORKERS").is_some() {
        return stack::run("view-bench", &[]);
    }
    eprintln!("$ nix develop .#synth -c cargo xtask view-bench");
    cmd::run(
        "nix",
        &["develop", ".#synth", "-c", "cargo", "xtask", "view-bench"],
    )
}

/// The environment of the test runs: the seed of the property tests, `SC_REQUIRE_ADAPTER` (a
/// test that needs an adapter, the render test of `sc-ui`, fails without one), and the software
/// Vulkan adapter of the dev shell for those tests alone (`SC_LVP_ICD` names its file), so that a
/// workstation run from the shell keeps the real GPU.
///
/// It sets no `CI` and no `CARGO_INCREMENTAL`. Cargo turns incremental compilation off when `CI`
/// is set, and the different profile hash made the test run rebuild every workspace crate that
/// the steps without it (`nextest list`, clippy, the donor, a build by hand) had built;
/// `CARGO_INCREMENTAL=1` would keep it on, but sccache refuses to compile when it is set.
fn test_env(icd: Option<&str>) -> Vec<(&str, &str)> {
    let mut env = vec![
        ("PROPTEST_RNG_SEED", PROPTEST_SEED),
        ("SC_REQUIRE_ADAPTER", "1"),
    ];
    if let Some(p) = icd {
        env.push(("VK_ICD_FILENAMES", p));
    }
    env
}

/// The cargo steps: lint, build checks, rustdoc, unused dependencies and tests.
fn cargo_checks(root: &Path, sel: &Selection, scope: &Scope, cache: bool) -> Result<()> {
    let has = |c: &str| sel.crates.contains(c);
    let icd = std::env::var("SC_LVP_ICD").ok();
    let seed = test_env(icd.as_deref());
    if scope.is_empty() {
        skip("clippy, rustdoc and tests", "no crate is affected");
    } else {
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
        )?;
    }
    // The optional features of sc-app must keep building and passing on their own.
    if has("sc-app") {
        cmd::run(
            "cargo",
            &[
                "clippy",
                "-p",
                "sc-app",
                "--no-default-features",
                "--all-targets",
                "--locked",
                "--",
                "-D",
                "warnings",
            ],
        )?;
    } else {
        skip("sc-app without default features", "sc-app is not affected");
    }
    // The profiling feature must keep building.
    for krate in ["sc-app", "sc-cli"] {
        if has(krate) {
            cmd::run(
                "cargo",
                &["check", "-p", krate, "--features", "tracy", "--locked"],
            )?;
        } else {
            skip(
                &format!("tracy check of {krate}"),
                "the crate is not affected",
            );
        }
    }
    // The trace test of the tracy build needs the feature, so the plain test run never builds it.
    if has("sc-app") {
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
    } else {
        skip("tracy trace test of sc-app", "sc-app is not affected");
    }
    if has("sc-cli") {
        sc_cli_without_tui(root, cache)?;
    } else {
        skip("sc-cli without default features", "sc-cli is not affected");
    }
    if !scope.is_empty() {
        cargo_scoped(
            &["doc"],
            scope,
            &["--no-deps", "--document-private-items", "--locked"],
            &[("RUSTDOCFLAGS", "-D warnings")],
        )?;
    }
    cmd::run("cargo-machete", &[])?;
    if !scope.is_empty() {
        testcache::nextest(root, &scope.args(), &[], &seed, cache)?;
    }
    if has("sc-app") {
        let scope = ["-p".to_owned(), "sc-app".to_owned()];
        testcache::nextest(root, &scope, &["--no-default-features"], &seed, cache)?;
    }
    Ok(())
}

/// The terminal UI is the default feature `tui` of sc-cli; without it `sc run FLOW` still
/// builds and prints plain lines. The scoped runs cover the default. The features `highlight`
/// (syntax colours of RTL snippets, a C grammar) and `tcl` (Tcl flow scripts, on in release
/// builds) are not default features, so they are tested here in one run with both on: the
/// scoped run has both off, this one has both on, so every feature is tested in both states.
/// The scoped clippy run lints their code with `--all-features`. Each variant is a separate
/// feature set, so it builds the dependency stack again; one run for the two keeps that at one.
fn sc_cli_without_tui(root: &Path, cache: bool) -> Result<()> {
    cmd::run(
        "cargo",
        &[
            "clippy",
            "-p",
            "sc-cli",
            "--no-default-features",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    let scope = ["-p".to_owned(), "sc-cli".to_owned()];
    let icd = std::env::var("SC_LVP_ICD").ok();
    let seed = test_env(icd.as_deref());
    testcache::nextest(root, &scope, &["--no-default-features"], &seed, cache)?;
    testcache::nextest(root, &scope, &["--features", "highlight"], &seed, cache)
}

fn isolated_tests(root: &std::path::Path) -> Result<()> {
    for features in [&[][..], &["--features", "command_line"][..]] {
        let mut args = vec![
            "nextest",
            "run",
            "-p",
            "sc-api",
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

    /// The mutation controls of `sc-equiv-model` run in the nextest step: the crate names
    /// itself as a dev-dependency with the feature, so its test builds have it on, and
    /// `tests/it/mutations.rs` does not compile without it. The full run covers the whole
    /// workspace, an affected run every selected crate.
    #[test]
    fn ci_runs_mutation_controls() {
        assert_eq!(Scope::Workspace.args(), ["--workspace"]);
        let manifest = include_str!("../../crates/sc-equiv-model/Cargo.toml");
        let dev = manifest
            .split("[dev-dependencies]")
            .nth(1)
            .unwrap_or_default();
        assert!(
            dev.lines().any(|l| l.starts_with("sc-equiv-model")
                && l.contains("features = [")
                && l.contains("\"mutation-controls\"")),
            "the self dev-dependency that turns on mutation-controls is missing"
        );
    }

    #[test]
    fn tooling_scope_passes_headless_packages_not_workspace() {
        let ws = affected::Workspace {
            packages: ["sc-core", "sc-ui", "sc-render", "sc-craft-adapter", "xtask"]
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
        assert_eq!(Scope::of(&tooling).args(), ["-p", "sc-core", "-p", "xtask"]);
        let combined = affected::select(
            &ws,
            &["xtask/src/ci.rs".into(), "crates/sc-ui/src/lib.rs".into()],
        );
        assert_eq!(
            Scope::of(&combined).args(),
            ["-p", "sc-core", "-p", "sc-ui", "-p", "xtask"]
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
    fn the_test_run_sets_neither_ci_nor_incremental() {
        let env = test_env(None);
        assert!(env.contains(&("SC_REQUIRE_ADAPTER", "1")));
        for key in ["CI", "CARGO_INCREMENTAL"] {
            assert!(!env.iter().any(|(k, _)| *k == key), "{key}");
        }
    }
}
