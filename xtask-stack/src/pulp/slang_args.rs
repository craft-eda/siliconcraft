//! The Slang options of the PULP package as knobs of our frontend.
//!
//! The package reads every variant with `PACKAGE_ARGS` (`common/yosys.tcl`) and the options of
//! the variant's `yosys-slang.args` (the manifest's `slang_args`). `translate` maps each
//! option to a knob of `rtl.read` and `synth.elaborate`, or says why it needs none. An option
//! it does not know is an error, so a new option of the package is never skipped silently.

use anyhow::{Result, bail};
use sc_api::knob::KnobValue;

/// The options that `common/yosys.tcl` of the package passes for every variant.
pub(crate) const PACKAGE_ARGS: [&str; 4] = [
    "--compat-mode",
    "--compat=vcs",
    "--allow-use-before-declare",
    "--best-effort-hierarchy",
];

/// The time scale that `read_slang` gives a design element without one (`fixup_options` of
/// yosys-slang sets `--timescale 1ns/1ns` when none is given); the package gives none.
pub(crate) const READ_SLANG_TIMESCALE: &str = "1ns/1ns";

/// What the options of a variant mean for our frontend.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Applied {
    /// The knobs to set, in order.
    pub knobs: Vec<(String, KnobValue)>,
    /// The options that need no knob, each with the reason.
    pub inherent: Vec<(String, &'static str)>,
}

/// One option's meaning: a knob, or the reason it needs none.
enum Meaning {
    Knob(&'static str, KnobValue),
    Inherent(&'static str),
}

fn meaning(arg: &str) -> Result<Meaning> {
    use Meaning::{Inherent, Knob};
    Ok(match arg {
        "--compat-mode" => Inherent(
            "deprecated in read_slang and always on (`help read_slang` of Yosys 0.70); no setting",
        ),
        "--compat=vcs" => Knob("frontend.compat", KnobValue::Str("vcs".into())),
        "--allow-use-before-declare" => {
            Knob("frontend.allow_use_before_declare", KnobValue::Bool(true))
        }
        "--best-effort-hierarchy" => Inherent(
            "the lowering always keeps the module hierarchy of the elaborated design, so the \
             option changes nothing",
        ),
        "--ignore-assertions" => Inherent(
            "assertions are already ignored, each with the note RTL0301 (construct rows of \
             `verification`)",
        ),
        "--ignore-initial" => Inherent(
            "initial procedures are already ignored, each with the note RTL0301 (row \
             `procedure/initial`)",
        ),
        "--ignore-timing" => Inherent(
            "delays are already ignored with the note RTL0301; an event or repeat control inside \
             an assignment stays an error, because ignoring it would change the behaviour",
        ),
        other => {
            if let Some(n) = other.strip_prefix("--unroll-limit=") {
                let Ok(n) = n.parse::<i64>() else {
                    bail!("Slang option `{other}`: `{n}` is not an integer");
                };
                Knob("frontend.unroll_limit", KnobValue::Int(n))
            } else {
                bail!("Slang option `{other}` has no meaning for our frontend yet");
            }
        }
    })
}

/// The meaning of the options of the package and of a variant (`args`), plus the defaults of
/// `read_slang` (the time scale, the translate-off regions and the `SYNTHESIS` define). Knob settings come in the order of the options; a repeated knob
/// keeps the last value, as the command line does.
pub(crate) fn translate(args: &[String]) -> Result<Applied> {
    let mut knobs: Vec<(String, KnobValue)> = Vec::new();
    let mut inherent = Vec::new();
    let all = PACKAGE_ARGS
        .iter()
        .map(|a| (*a).to_owned())
        .chain(args.iter().cloned());
    for arg in all {
        match meaning(&arg)? {
            Meaning::Knob(name, value) => {
                knobs.retain(|(n, _)| n != name);
                knobs.push((name.to_owned(), value));
            }
            Meaning::Inherent(why) => inherent.push((arg, why)),
        }
    }
    knobs.push((
        "frontend.default_timescale".to_owned(),
        KnobValue::Str(READ_SLANG_TIMESCALE.into()),
    ));
    // `read_slang` also skips the translate-off comment regions and defines SYNTHESIS, unless
    // told not to; the package does not tell it not to.
    knobs.push(("frontend.translate_off".to_owned(), KnobValue::Bool(true)));
    knobs.push((
        "frontend.synthesis_define".to_owned(),
        KnobValue::Bool(true),
    ));
    Ok(Applied { knobs, inherent })
}

/// Fails unless `tcl` (the package's `common/yosys.tcl`) still passes every option of
/// `PACKAGE_ARGS`, so a change of the package cannot leave the list out of date.
pub(crate) fn check_package_args(tcl: &str) -> Result<()> {
    for arg in PACKAGE_ARGS {
        if !tcl.contains(arg) {
            bail!("common/yosys.tcl of the package no longer passes `{arg}`");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn knob(a: &Applied, name: &str) -> Option<KnobValue> {
        a.knobs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    }

    #[test]
    fn the_package_options_set_compat_and_use_before_declare() {
        let a = translate(&[]).unwrap();
        assert_eq!(
            knob(&a, "frontend.compat"),
            Some(KnobValue::Str("vcs".into()))
        );
        assert_eq!(
            knob(&a, "frontend.allow_use_before_declare"),
            Some(KnobValue::Bool(true))
        );
        // The time scale is the default that read_slang gives, not an option of the package.
        assert_eq!(
            knob(&a, "frontend.default_timescale"),
            Some(KnobValue::Str("1ns/1ns".into()))
        );
        // Nor are the translate-off regions and the SYNTHESIS define: read_slang does both.
        assert_eq!(
            knob(&a, "frontend.translate_off"),
            Some(KnobValue::Bool(true))
        );
        assert_eq!(
            knob(&a, "frontend.synthesis_define"),
            Some(KnobValue::Bool(true))
        );
        assert_eq!(knob(&a, "frontend.unroll_limit"), None);
        let named: Vec<&str> = a.inherent.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(named, ["--compat-mode", "--best-effort-hierarchy"]);
    }

    #[test]
    fn the_options_of_a_variant_are_applied_or_explained() {
        let a = translate(&args(&[
            "--ignore-assertions",
            "--ignore-initial",
            "--ignore-timing",
            "--unroll-limit=100000",
        ]))
        .unwrap();
        assert_eq!(
            knob(&a, "frontend.unroll_limit"),
            Some(KnobValue::Int(100_000))
        );
        let named: Vec<&str> = a.inherent.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            named,
            [
                "--compat-mode",
                "--best-effort-hierarchy",
                "--ignore-assertions",
                "--ignore-initial",
                "--ignore-timing"
            ]
        );
        let timing = a.inherent.iter().find(|(n, _)| n == "--ignore-timing");
        assert!(timing.unwrap().1.contains("stays an error"));
    }

    #[test]
    fn an_unknown_option_or_a_bad_value_is_an_error() {
        let e = translate(&args(&["--no-proc"])).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Slang option `--no-proc` has no meaning for our frontend yet"
        );
        let e = translate(&args(&["--unroll-limit=many"])).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Slang option `--unroll-limit=many`: `many` is not an integer"
        );
    }

    #[test]
    fn a_repeated_knob_keeps_the_last_value() {
        let a = translate(&args(&["--unroll-limit=5", "--unroll-limit=7"])).unwrap();
        let limits: Vec<_> = a
            .knobs
            .iter()
            .filter(|(n, _)| n == "frontend.unroll_limit")
            .collect();
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].1, KnobValue::Int(7));
    }

    #[test]
    fn every_variant_of_the_manifest_translates() {
        let m =
            crate::pulp::manifest::Manifest::parse(include_str!("../../../bench/corpus/pulp.toml"))
                .unwrap();
        // 23 of the package and `cva6.narrow`.
        assert_eq!(m.variant.len(), 24);
        for v in &m.variant {
            translate(&v.slang_args).unwrap_or_else(|e| panic!("{}: {e}", v.id));
        }
    }

    #[test]
    fn the_package_script_is_checked_for_the_options() {
        let tcl = "set read_args [list --compat-mode --compat=vcs \\\n --allow-use-before-declare \\\n --best-effort-hierarchy]";
        check_package_args(tcl).unwrap();
        let e = check_package_args(&tcl.replace("--compat=vcs", "")).unwrap_err();
        assert_eq!(
            e.to_string(),
            "common/yosys.tcl of the package no longer passes `--compat=vcs`"
        );
    }
}
