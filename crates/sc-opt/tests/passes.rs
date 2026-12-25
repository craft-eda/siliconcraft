//! The pass tests on IR text for the passes of this crate: one test for each case file under
//! `tests/passes/`, named by its path (`datatest-stable`, its own process because of the
//! harness). The case format, the checker and the blessing are the ones of `sc-synth`
//! (`sc-lit`; page "Writing pass tests"); only the hosts differ (`tests/support/`).
//!
//! A `.sw` case is a Word IR text whose `RUN:` line is `word(lower),bit(datapath)`
//! (`run_datapath` of `tests/support/datapath_host.rs`): the lowering marks the adders and the pass chooses
//! their architecture with a trial map on the sky130 library set and the constraints of the
//! `SDC:` file (named relative to the case). The printed result is the Bit IR, then the notes and
//! one `// region ...` line for each adder region. The function check proves the Bit IR after the
//! pass equal to the lowered one (`sc-check`, paired by port name). The options of `datapath`
//! are its knobs (`datapath{force=["top.add0=ripple"]}`). The faults of a `MUTATE:` line are
//! those of `sc_opt::hooks::DatapathFault`.
//!
//! A `.sb` case is a Bit IR text whose `RUN:` line is `bit(late_cofactor)` (`run_late` of
//! `tests/support/late_cofactor_host.rs`): the pass runs with `logic_opt.late_cofactor` on, the
//! sky130 library set and the constraints of the `SDC:` file; the words `knob=<name>:<value>` and
//! `threads=<n>` of the line set a knob and the pool. The printed result is the Bit IR, then the
//! notes `SYN093x`; the function check proves it equal to the text. The faults of a `MUTATE:` line
//! are those of `sc_opt::hooks::LateCofactorFault`.

#![allow(
    dead_code,
    reason = "the checks are shared with the case binary of `sc-synth`"
)]

#[path = "support/datapath_host.rs"]
mod datapath_host;

#[path = "support/netlist_host.rs"]
mod netlist_host;

#[path = "support/late_cofactor_host.rs"]
mod late_cofactor_host;

#[path = "../../sc-synth/tests/shared/case_checks.rs"]
mod case_checks;

use case_checks::{bit_same_function, failure, lib_set, read_failure};
use datapath_host::run_datapath;
use datatest_stable::Utf8Path;
use late_cofactor_host::run_late;
use sc_lit::{Case, Failure, Outcome, run_case};
use sc_opt::hooks::{DatapathFault, LateCofactorFault};
use sc_synth::host::{BitText, WordText};

fn datapath_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let fault = match name {
        None => None,
        Some("datapath.no_corners") => Some(DatapathFault::NoCorners),
        Some("datapath.profile_for_met") => Some(DatapathFault::ProfileForMet),
        Some("datapath.profile_ignores_arrivals") => Some(DatapathFault::ProfileIgnoresArrivals),
        Some("datapath.profile_any_width") => Some(DatapathFault::ProfileAnyWidth),
        Some("datapath.unit_unseeded") => Some(DatapathFault::UnitUnseeded),
        Some("datapath.unit_top_keeps_blocks") => Some(DatapathFault::UnitTopKeepsBlocks),
        Some("datapath.unit_clock_dropped") => Some(DatapathFault::UnitClockDropped),
        Some("datapath.unit_wrong_site_unit") => Some(DatapathFault::UnitWrongSiteUnit),
        Some(other) => {
            return Err(Failure {
                code: String::new(),
                message: format!("datapath has no fault `{other}`"),
                bad_request: true,
            });
        }
    };
    // The pass reads its faults once, on this thread, before any parallel work.
    let _armed = fault.map(sc_opt::hooks::arm);
    let text = WordText::read(&case.input, path.as_str()).map_err(|d| read_failure(&d))?;
    let sdc = case_sdc(path, case)?;
    let made = run_datapath(
        &text,
        &case.run,
        sdc.as_ref().map(|(t, f)| (t.as_str(), f.as_str())),
        lib_set(),
    )
    .map_err(|d| failure(&d))?;
    Ok(Outcome {
        function: bit_same_function(&made.before, &made.after, false),
        printed: made.print(),
        reference: Ok(()),
    })
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature the datatest harness calls"
)]
fn datapath_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &|c, m| {
        datapath_run(path, c, m)
    })?)
}

/// The fault of the `MUTATE:` name `name` of `late_cofactor`.
fn late_fault(name: &str) -> Result<LateCofactorFault, Failure> {
    let f = match name {
        "late_cofactor.polarity_swapped" => LateCofactorFault::PolaritySwapped,
        "late_cofactor.no_gain" => LateCofactorFault::NoGain,
        "late_cofactor.window_unbounded" => LateCofactorFault::WindowUnbounded,
        "late_cofactor.earliest" => LateCofactorFault::Earliest,
        "late_cofactor.gain_uncapped" => LateCofactorFault::GainUncapped,
        "late_cofactor.budget_ignored" => LateCofactorFault::BudgetIgnored,
        "late_cofactor.made_per_trial" => LateCofactorFault::MadePerTrial,
        "late_cofactor.unfixed_at_zero" => LateCofactorFault::UnfixedAtZero,
        "late_cofactor.met_roots_taken" => LateCofactorFault::MetRootsTaken,
        "late_cofactor.miss_ignored" => LateCofactorFault::MissIgnored,
        "late_cofactor.trial_arrivals_kept" => LateCofactorFault::TrialArrivalsKept,
        other => {
            return Err(Failure {
                code: String::new(),
                message: format!("late_cofactor has no fault `{other}`"),
                bad_request: true,
            });
        }
    };
    Ok(f)
}

/// The constraints of the `SDC:` line of `case` (named relative to the case file), if any.
fn case_sdc(path: &Utf8Path, case: &Case) -> Result<Option<(String, String)>, Failure> {
    case.sdc
        .as_ref()
        .map(|f| {
            let file = path.parent().map_or_else(|| f.into(), |p| p.join(f));
            std::fs::read_to_string(&file)
                .map(|t| (t, f.clone()))
                .map_err(|e| Failure {
                    code: String::new(),
                    message: format!("`SDC: {f}` does not read: {e}"),
                    bad_request: true,
                })
        })
        .transpose()
}

fn late_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let fault = name.map(late_fault).transpose()?;
    let text = BitText::read(&case.input, path.as_str()).map_err(|d| read_failure(&d))?;
    let sdc = case_sdc(path, case)?;
    let made = run_late(
        &text,
        &case.run,
        sdc.as_ref().map(|(t, f)| (t.as_str(), f.as_str())),
        lib_set(),
        fault,
    )
    .map_err(|d| failure(&d))?;
    Ok(Outcome {
        function: bit_same_function(&made.before, &made.after, false),
        printed: made.print(),
        reference: Ok(()),
    })
}

/// A `.sb` case: a Bit IR text and the pass `late_cofactor` with the constraints of its `SDC:`
/// file.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature the datatest harness calls"
)]
fn late_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &|c, m| {
        late_run(path, c, m)
    })?)
}

/// A `.sn` case: a netlist text and the pass `repair_design` (page "Writing pass tests").
#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature the datatest harness calls"
)]
fn netlist_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    let base = path.parent().map_or_else(
        || std::path::PathBuf::from("."),
        |p| p.as_std_path().to_path_buf(),
    );
    Ok(run_case(path.as_str(), &text, &|c, m| {
        netlist_host::run_netlist(path.as_str(), &base, c, m)
    })?)
}

datatest_stable::harness! {
    { test = datapath_case, root = "tests/passes", pattern = r"^.*\.sw$" },
    { test = netlist_case, root = "tests/passes", pattern = r"^.*\.sn$" },
    { test = late_case, root = "tests/passes", pattern = r"^.*\.sb$" },
}
