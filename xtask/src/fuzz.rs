//! `cargo xtask fuzz`: coverage-guided fuzzing with cargo-fuzz. Optional; not part of CI.

use anyhow::Result;

use crate::{cmd, workspace_root};

/// The fuzz targets in `fuzz/fuzz_targets`.
#[derive(clap::ValueEnum, Clone, Copy)]
pub enum Target {
    /// The Liberty reader.
    Liberty,
    /// The LEF reader.
    Lef,
    /// The Liberty function expression parser.
    LibertyExpr,
    /// The structural Verilog reader.
    Verilog,
    /// The SDC reader.
    Sdc,
    /// The Bookshelf readers.
    Bookshelf,
    /// The DEF reader.
    Def,
}

impl Target {
    fn name(self) -> &'static str {
        match self {
            Target::Liberty => "liberty",
            Target::Lef => "lef",
            Target::LibertyExpr => "liberty_expr",
            Target::Verilog => "verilog",
            Target::Sdc => "sdc",
            Target::Bookshelf => "bookshelf",
            Target::Def => "def",
        }
    }
}

/// Runs `cargo fuzz run` for `seconds`. `RUSTC_BOOTSTRAP=1` lets the stable toolchain accept
/// the unstable flags that cargo-fuzz passes.
pub fn run(target: Target, seconds: u32) -> Result<()> {
    std::env::set_current_dir(workspace_root())?;
    let max_time = format!("-max_total_time={seconds}");
    cmd::run_with(
        "cargo",
        &[
            "fuzz",
            "run",
            target.name(),
            "--fuzz-dir",
            "fuzz",
            "--sanitizer",
            "none",
            "--",
            &max_time,
        ],
        None,
        &[("RUSTC_BOOTSTRAP", "1")],
    )
}
