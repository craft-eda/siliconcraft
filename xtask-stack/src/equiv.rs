//! `cargo xtask equiv`: commands of the equivalence check that need the pinned tools.
//!
//! - `kinds [--check]` lists every AST kind of the pinned slang (`kinds.rs`) and writes
//!   `crates/sc-equiv-rtl/data/slang-kinds.tsv`. It needs `SC_EQUIV_TOOLS` (`nix develop .#synth`).
//!
//! - `cert-real` runs the tests of the certificate check that need the real pinned tools
//!   (certifaiger, `CaDiCaL`, lrat-trim, and `aigsim` for the trace check). They are `#[ignore]`d in `cargo xtask ci`, which has no
//!   tools. The command fails when `SC_EQUIV_TOOLS` is not set. It needs `nix develop .#synth`.
//!
//! - `witness-fixtures` rewrites the model and witness files of
//!   `crates/sc-equiv-search/tests/fixtures/cert/` and the `cone-*` files of
//!   `crates/sc-equiv-cert/tests/fixtures/` from the code that writes them. The pinned
//!   certifaiger must then be run on them by hand (`nix develop .#ref`).
//!
//! Tests (part of CI) check that every AST kind the slang worker emits is in the checked-in
//! inventory, so the inventory and the worker list cannot drift apart.

mod control;
mod gold_size;
mod kinds;
mod measure;
mod pair_drops;
pub(crate) mod record;
mod survey;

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
    /// and the `cone-*` files of `crates/sc-equiv-cert/tests/fixtures/` (the tests
    /// `cert_fixtures_are_current` fail when they differ from the code).
    WitnessFixtures,
    /// Run the worker's `--ast-json` mode on the cases `crates/sc-equiv-rtl/tests/rtl/read_*.sv`
    /// and store the JSON in `tests/ast/`. Needs `nix develop .#synth`.
    Record {
        /// Only this case.
        #[arg(long)]
        case: Option<String>,
    },
    /// Run the worker again on the same cases and require the canonical dump of each fresh run
    /// to equal the dump of the stored JSON (not the bytes). Needs `nix develop .#synth`.
    Check,
    /// Measure the worker's `--ast-json` mode and the reader on `ibex-small` and
    /// `cdc-fifo-gray` (or one design, or the whole manifest corpus): JSON size over source
    /// size, wall time and peak memory of each, the load average. `ibex-small` must meet the
    /// gate (JSON at most 20 times the sources, worker plus reader under 30 s). Needs
    /// `nix develop .#synth`.
    Measure {
        /// `ibex-small`, `cdc-fifo-gray` or `corpus`.
        #[arg(long)]
        design: Option<String>,
    },
    /// Run the plain slang driver with the flags of `slang-settings.md` and the worker's
    /// `--ast-json` mode on the RTL cases of the frontend and of the reader, and require equal
    /// canonical dumps through the reader. Needs `nix develop .#synth`.
    Control {
        /// Only this case.
        #[arg(long)]
        case: Option<String>,
        /// Write the two JSON files of every case compared into this directory.
        #[arg(long)]
        keep: Option<std::path::PathBuf>,
    },
    /// Map a corpus case with the gold RTL mapping and print the first refusal of `map::map` and
    /// the table of the constructs the reader refuses across the file (code, kind, count, first
    /// location, by count). A measurement: the exit is 0 whatever the mapping says. Needs
    /// `nix develop .#synth`.
    Survey {
        /// The corpus case, such as `ibex-small`.
        #[arg(long)]
        case: String,
        /// Also write the table as JSON.
        #[arg(long)]
        json: Option<std::path::PathBuf>,
        /// Also write the AST JSON of the worker to this file (the gold input of a netlist run).
        #[arg(long)]
        save_ast: Option<std::path::PathBuf>,
    },
    /// Profile where the AND gates of the two sides of a netlist run come from: per instance, per
    /// op, value and x rail, the x sources of gold and the register file. A measurement; the
    /// exit is 0 unless a side does not map. Needs `nix develop` (`SC_SKY130_HD`).
    GoldSize {
        /// The AST JSON of the gold RTL (`equiv survey --save-ast`).
        #[arg(long)]
        ast: std::path::PathBuf,
        /// The netlist.
        #[arg(long)]
        netlist: std::path::PathBuf,
        /// The Liberty file (default the sky130 HD typical corner of `SC_SKY130_HD`).
        #[arg(long)]
        liberty: Option<std::path::PathBuf>,
        /// The top module.
        #[arg(long, default_value = "ibex_top")]
        top: String,
        /// The clock port (rising edge).
        #[arg(long, default_value = "clk_i")]
        clock: String,
        /// Also profile gold encoded two-valued.
        #[arg(long)]
        gold_two: bool,
        /// Instead of the profile, list the gold x sources that something reads, with the
        /// registers each reaches and a simulation from reset (`rst_ni` low for one step).
        #[arg(long)]
        x_sources: bool,
        /// Instead of the profile, replay why the first N register pairs leave the paired
        /// stage of the induction (`pair_drops.rs`).
        #[arg(long)]
        pair_drops: Option<usize>,
        /// The rows of each table.
        #[arg(long, default_value_t = 20)]
        rows: usize,
        /// The module name prefix of the instances whose table is printed at the end.
        #[arg(long, default_value = "ibex_register_file")]
        focus: String,
    },
    /// Runs the worker under the measuring harness in a fresh process (used by `measure`).
    #[command(hide = true)]
    MeasureWorker {
        /// The directory with `bundle.json`.
        #[arg(long)]
        dir: std::path::PathBuf,
    },
    /// Reads an AST JSON file and prints the time and memory (used by `measure`).
    #[command(hide = true)]
    MeasureReader {
        /// The file.
        #[arg(long)]
        file: std::path::PathBuf,
    },
}

/// Run an action.
pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::Kinds { check } => kinds::run(root, *check),
        Action::CertReal => cert_real(),
        Action::Record { case } => record::record(root, case.as_deref()),
        Action::Check => record::check(root),
        Action::Measure { design } => measure::run(root, design.as_deref()),
        Action::Control { case, keep } => control::run(root, case.as_deref(), keep.as_deref()),
        Action::Survey {
            case,
            json,
            save_ast,
        } => survey::run(root, case, json.as_deref(), save_ast.as_deref()),
        Action::GoldSize {
            ast,
            netlist,
            liberty,
            top,
            clock,
            gold_two,
            x_sources,
            pair_drops,
            rows,
            focus,
        } => gold_size::run(&gold_size::Opts {
            ast,
            netlist,
            liberty: liberty.as_deref(),
            top,
            clock,
            gold_two: *gold_two,
            x_sources: *x_sources,
            pair_drops: *pair_drops,
            rows: *rows,
            focus,
        }),
        Action::MeasureWorker { dir } => measure::measure_worker(dir),
        Action::MeasureReader { file } => measure::measure_reader(file),
        Action::WitnessFixtures => crate::cmd::run_with(
            "cargo",
            &[
                "nextest",
                "run",
                "-p",
                "sc-equiv-search",
                "-p",
                "sc-equiv",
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
    "-p",
    "sc-equiv-aig",
    "equiv::cert_real",
    "aigsim_real",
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
        // The trace check is compared with the pinned `aigsim` in `sc-equiv-aig`.
        let sim = read("crates/sc-equiv-aig/tests/check_trace.rs");
        assert!(super::CERT_REAL_ARGS.contains(&"aigsim_real"));
        assert!(super::CERT_REAL_ARGS.contains(&"sc-equiv-aig"));
        let named = sim
            .split("#[test]")
            .filter(|t| t.contains("fn aigsim_real"))
            .collect::<Vec<_>>();
        assert!(!named.is_empty(), "no aigsim_real test");
        assert!(
            named
                .iter()
                .all(|t| t.trim_start().starts_with("#[ignore = ")),
            "every aigsim_real test is #[ignore]d"
        );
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

    /// Fails unless the inventory records the slang commit that `nix/slang.json` pins.
    fn check_inventory_pin(inventory: &str, slang_pin: &str) -> Result<(), String> {
        let recorded = recorded_commit(inventory).ok_or("the inventory records no slang commit")?;
        let pinned = pinned_commit(slang_pin).ok_or("nix/slang.json has no rev")?;
        if recorded == pinned {
            Ok(())
        } else {
            Err(format!(
                "the inventory is for slang {recorded}, nix/slang.json pins {pinned}: run `cargo xtask equiv kinds`"
            ))
        }
    }

    #[test]
    fn inventory_is_for_the_pinned_slang() {
        let inventory = read("crates/sc-equiv-rtl/data/slang-kinds.tsv");
        let nix = read("nix/slang.json");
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
