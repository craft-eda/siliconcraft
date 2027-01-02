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
    /// The tile decoders.
    Tiles,
    /// The SPEF reader and writer.
    Spef,
    /// The reader and the writer of interconnect model files.
    Rcmodel,
    /// The `OpenRCX` rules reader.
    RcxRules,
    /// The VCD reader (one read against reads cut into byte ranges).
    Vcd,
    /// The FST reader (a read at one thread against a read at four).
    Fst,
    /// Differential fuzzing of synthesis against the sign-off checker (`--seed`, `--flow`;
    /// needs `nix develop .#ref`).
    SynthDiff,
}

impl Target {
    /// Every cargo-fuzz target (`synth-diff` is not one).
    #[cfg(test)]
    const ALL: [Target; 19] = [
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
        Target::Tiles,
        Target::Spef,
        Target::Rcmodel,
        Target::RcxRules,
        Target::Vcd,
        Target::Fst,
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
            Target::Tiles => "tiles",
            Target::Spef => "spef",
            Target::Rcmodel => "rcmodel",
            Target::RcxRules => "rcx_rules",
            Target::Vcd => "vcd",
            Target::Fst => "fst",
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
    let mut args = vec![
        "fuzz".to_owned(),
        "run".to_owned(),
        target.name().to_owned(),
        "--fuzz-dir".to_owned(),
        "fuzz".to_owned(),
        "--sanitizer".to_owned(),
        "none".to_owned(),
        "--".to_owned(),
        max_time,
    ];
    if let Some(dict) = dictionary(target) {
        args.push(format!("-dict={}", dict.display()));
    }
    seed_corpus(target)?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cmd::run_with("cargo", &args, None, &[("RUSTC_BOOTSTRAP", "1")])
}

/// The dictionary of a target, `fuzz/dictionaries/<name>.dict`, when it has one.
fn dictionary(target: Target) -> Option<std::path::PathBuf> {
    let path = workspace_root().join(format!("fuzz/dictionaries/{}.dict", target.name()));
    path.is_file().then_some(path)
}

/// Writes the seeds of a target to its corpus directory (`fuzz/corpus/<name>`, ignored by
/// the repository): the examples of the format page for the Word IR text reader.
fn seed_corpus(target: Target) -> Result<()> {
    let dir = workspace_root().join(format!("fuzz/corpus/{}", target.name()));
    if matches!(target, Target::Vcd | Target::Fst) {
        // The files of the tests of the crate: hand written and from a simulator.
        std::fs::create_dir_all(&dir)?;
        let ext = if matches!(target, Target::Vcd) {
            "vcd"
        } else {
            "fst"
        };
        let data = workspace_root().join("crates/craft-wave/tests/data");
        for entry in std::fs::read_dir(data)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == ext)
                && let Some(name) = path.file_name()
            {
                std::fs::copy(&path, dir.join(name))?;
            }
        }
        return Ok(());
    }
    if !matches!(target, Target::WordText) {
        return Ok(());
    }
    std::fs::create_dir_all(&dir)?;
    for (i, seed) in craft_word::fuzz::seeds().iter().enumerate() {
        std::fs::write(dir.join(format!("page_{i:03}")), seed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_listed() {
        let names: Vec<&str> = Target::ALL.iter().map(|t| t.name()).collect();
        assert!(names.contains(&"word_text") && names.contains(&"aiger"));
        assert!(names.contains(&"rtl_exchange") && names.contains(&"checkpoint"));
        assert!(dictionary(Target::WordText).is_some());
        for t in Target::ALL {
            let file = workspace_root().join(format!("fuzz/fuzz_targets/{}.rs", t.name()));
            assert!(file.is_file(), "{}", file.display());
        }
    }
}
