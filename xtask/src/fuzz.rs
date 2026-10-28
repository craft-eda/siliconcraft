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
    /// The bus and bundle expansion of the lib build, on Liberty input.
    BusExpansion,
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
    /// The Word IR text reader.
    WordText,
    /// The Bit IR text reader.
    BitText,
    /// The AIGER reader.
    Aiger,
    /// The RTL exchange reader.
    RtlExchange,
    /// The checkpoint reader.
    Checkpoint,
    /// Differential fuzzing of synthesis against the sign-off checker (`--seed`, `--flow`;
    /// needs `nix develop .#ref`).
    SynthDiff,
}

impl Target {
    /// Every cargo-fuzz target (`synth-diff` is not one).
    #[cfg(test)]
    const ALL: [Target; 13] = [
        Target::Liberty,
        Target::BusExpansion,
        Target::Lef,
        Target::LibertyExpr,
        Target::Verilog,
        Target::Sdc,
        Target::Bookshelf,
        Target::Def,
        Target::WordText,
        Target::BitText,
        Target::Aiger,
        Target::RtlExchange,
        Target::Checkpoint,
    ];

    fn name(self) -> &'static str {
        match self {
            Target::Liberty => "liberty",
            Target::Lef => "lef",
            Target::BusExpansion => "bus_expansion",
            Target::LibertyExpr => "liberty_expr",
            Target::Verilog => "verilog",
            Target::Sdc => "sdc",
            Target::Bookshelf => "bookshelf",
            Target::Def => "def",
            Target::WordText => "word_text",
            Target::BitText => "bit_text",
            Target::Aiger => "aiger",
            Target::RtlExchange => "rtl_exchange",
            Target::Checkpoint => "checkpoint",
            Target::SynthDiff => "synth-diff",
        }
    }
}

/// Runs `cargo fuzz run` for `seconds`. `RUSTC_BOOTSTRAP=1` lets the stable toolchain accept
/// the unstable flags that cargo-fuzz passes.
///
/// `seed` and `flow` belong to `synth-diff` (defaults 1 and `reference`); any other target
/// refuses them.
pub fn run(
    target: Target,
    seconds: u32,
    seed: Option<u64>,
    flow: Option<crate::fuzz_synth::Flow>,
) -> Result<()> {
    if matches!(target, Target::SynthDiff) {
        return crate::fuzz_synth::run(
            &workspace_root(),
            seconds,
            seed.unwrap_or(1),
            flow.unwrap_or(crate::fuzz_synth::Flow::Reference),
        );
    }
    if seed.is_some() || flow.is_some() {
        anyhow::bail!("--seed and --flow apply to the synth-diff target only");
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_listed() {
        let names: Vec<&str> = Target::ALL.iter().map(|t| t.name()).collect();
        assert!(names.contains(&"word_text") && names.contains(&"aiger"));
        assert!(names.contains(&"rtl_exchange") && names.contains(&"checkpoint"));
        for t in Target::ALL {
            let file = workspace_root().join(format!("fuzz/fuzz_targets/{}.rs", t.name()));
            assert!(file.is_file(), "{}", file.display());
        }
    }
}
