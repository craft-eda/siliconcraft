//! `cargo xtask equiv`: commands of the equivalence check that need the pinned tools.
//!
//! - `kinds [--check]` lists every AST kind of the pinned slang (`kinds.rs`) and writes
//!   `crates/sc-equiv-rtl/data/slang-kinds.tsv`. It needs `SC_EQUIV_TOOLS` (`nix develop .#synth`).
//!
//! - `cert-real` runs the tests of the certificate check that need the real pinned tools
//!   (certifaiger, `CaDiCaL`, lrat-trim). They are `#[ignore]`d in `cargo xtask ci`, which has no
//!   tools. The command fails when `SC_EQUIV_TOOLS` is not set. It needs `nix develop .#synth`.
//!
//! - `witness-fixtures` rewrites the model and witness files of
//!   `crates/sc-equiv-search/tests/fixtures/cert/` from the code that writes them. The pinned
//!   certifaiger must then be run on them by hand (`nix develop .#ref`).
//!
//! Tests (part of CI) check that every AST kind the slang worker emits is in the checked-in
//! inventory, so the inventory and the worker list cannot drift apart.

mod kinds;

use std::path::Path;

use anyhow::Result;
use clap::Subcommand;

/// The `equiv` actions.
#[derive(Subcommand)]
pub enum Action {
    /// Write the inventory of every AST kind of the pinned slang (`SLANG_ENUM` of the headers
    /// under `include/slang/ast/`) to `crates/sc-equiv-rtl/data/slang-kinds.tsv`. Needs
    /// `SC_EQUIV_TOOLS` (run inside `nix develop .#synth`).
    Kinds {
        /// Fail if the file differs from what the headers give, instead of writing it.
        #[arg(long)]
        check: bool,
    },
    /// Run the tests of the certificate check with the real pinned tools (certifaiger, `CaDiCaL`,
    /// lrat-trim): the `#[ignore]`d tests of `equiv::cert_real` in `sc-app`. Fails when the
    /// tool manifest is missing instead of skipping. Needs `SC_EQUIV_TOOLS` (run inside
    /// `nix develop .#synth`).
    CertReal,
    /// Rewrite the model and witness files of `crates/sc-equiv-search/tests/fixtures/cert/`
    /// (the test `cert_fixtures_are_current` fails when they differ from the code).
    WitnessFixtures,
}

/// Run an action.
pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::Kinds { check } => kinds::run(root, *check),
        Action::CertReal => cert_real(),
        Action::WitnessFixtures => crate::cmd::run_with(
            "cargo",
            &[
                "nextest",
                "run",
                "-p",
                "sc-equiv-search",
                "cert_fixtures_are_current",
            ],
            None,
            &[("SC_UPDATE_FIXTURES", "1")],
        ),
    }
}

/// The nextest arguments of [`Action::CertReal`].
const CERT_REAL_ARGS: &[&str] = &[
    "nextest",
    "run",
    "--locked",
    "-p",
    "sc-app",
    "equiv::cert_real",
    "--run-ignored",
    "only",
    "--no-tests=fail",
];

fn cert_real() -> Result<()> {
    if std::env::var_os("SC_EQUIV_TOOLS").is_none() {
        anyhow::bail!(
            "SC_EQUIV_TOOLS is not set: run `cargo xtask equiv cert-real` inside `nix develop .#synth`"
        );
    }
    crate::cmd::run("cargo", CERT_REAL_ARGS)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::kinds::{inventory_lines, missing_worker_kinds, pinned_commit, recorded_commit};

    /// The enums of the worker list that are no slang enum: attribute names.
    const NOT_AST_ENUMS: &[&str] = &["attribute"];

    fn read(rel: &str) -> String {
        let path = crate::workspace_root().join(rel);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    }

    /// The real-tool tests of the certificate check run nowhere else, so the nightly job must
    /// call the command, and the tests it selects must exist and be ignored.
    #[test]
    fn the_nightly_job_runs_the_real_certificate_tests() {
        let nightly = read(".github/workflows/nightly.yml");
        assert!(
            nightly.contains("nix develop .#synth -c cargo xtask equiv cert-real"),
            "nightly.yml does not run `cargo xtask equiv cert-real` in .#synth"
        );
        let tests = read("crates/sc-app/src/equiv/cert_real.rs");
        assert!(super::CERT_REAL_ARGS.contains(&"equiv::cert_real"));
        let ignored = tests.matches("#[ignore = ").count();
        let all = tests.matches("#[test]").count();
        assert!(all >= 6, "{all} tests");
        assert_eq!(ignored, all, "every real-tool test is #[ignore]d");
    }

    #[test]
    fn every_worker_kind_is_in_the_inventory() {
        let worker = read("workers/slang/kinds.tsv");
        let inventory = read("crates/sc-equiv-rtl/data/slang-kinds.tsv");
        let missing = missing_worker_kinds(&worker, &inventory, NOT_AST_ENUMS);
        assert!(missing.is_empty(), "not in the inventory: {missing:?}");
        // The check looks at many rows.
        assert!(inventory_lines(&inventory).len() > 350);
    }

    /// Fails unless the inventory records the slang commit that `nix/slang.nix` pins.
    fn check_inventory_pin(inventory: &str, slang_nix: &str) -> Result<(), String> {
        let recorded = recorded_commit(inventory).ok_or("the inventory records no slang commit")?;
        let pinned = pinned_commit(slang_nix).ok_or("nix/slang.nix has no rev")?;
        if recorded == pinned {
            Ok(())
        } else {
            Err(format!(
                "the inventory is for slang {recorded}, nix/slang.nix pins {pinned}: run `cargo xtask equiv kinds`"
            ))
        }
    }

    #[test]
    fn inventory_is_for_the_pinned_slang() {
        let inventory = read("crates/sc-equiv-rtl/data/slang-kinds.tsv");
        let nix = read("nix/slang.nix");
        check_inventory_pin(&inventory, &nix).unwrap();
        // The check can fail: another recorded commit, none recorded, another pin.
        let other = inventory.replacen("# slang 4", "# slang 5", 1);
        assert!(
            check_inventory_pin(&other, &nix)
                .unwrap_err()
                .contains("pins")
        );
        assert!(check_inventory_pin("enum\tvalue\theader\n", &nix).is_err());
        assert!(check_inventory_pin(&inventory, "rev = \"abc\";").is_err());
    }

    #[test]
    fn missing_worker_kinds_finds_gaps() {
        let inventory = "enum\tvalue\theader\nA\tx\ta.h\nA\ty\ta.h\n";
        let ok = "enum\tkind\tcontext\nA\tx\tc\nZ\tfree\tc\n";
        assert_eq!(missing_worker_kinds(ok, inventory, &["Z"]), [] as [&str; 0]);
        // A kind the inventory lacks.
        let gap = "enum\tkind\tcontext\nA\tq\tc\n";
        assert_eq!(missing_worker_kinds(gap, inventory, &["Z"]), ["A::q"]);
        // An enum the inventory lacks and the exceptions do not name.
        let other = "enum\tkind\tcontext\nB\tx\tc\n";
        assert_eq!(missing_worker_kinds(other, inventory, &["Z"]), ["B::x"]);
        // A method name is matched by its KnownSystemName value, without case.
        let known = "enum\tvalue\theader\nKnownSystemName\tRandomize\tk.h\n";
        let method =
            "enum\tkind\tcontext\nSystemSubroutine\trandomize\tc\nSystemSubroutine\tnope\tc\n";
        assert_eq!(
            missing_worker_kinds(method, known, &[]),
            ["SystemSubroutine::nope"]
        );
        // The exception list is exact.
        assert_eq!(missing_worker_kinds(ok, inventory, &[]), ["Z::free"]);
    }
}
