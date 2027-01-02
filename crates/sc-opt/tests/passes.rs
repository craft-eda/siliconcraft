//! The pass tests on IR text for the passes of this crate: one test for each case file under
//! `tests/passes/`, named by its path (`datatest-stable`, its own process because of the
//! harness). The case format, the checker and the blessing are the ones of `sc-synth`
//! (`craft-lit`; page "Writing pass tests"); only the hosts differ (`tests/support/`).
//!
//! A `.sw` case is a Word IR text whose `RUN:` line is `word(lower),bit(datapath)`
//! (`run_datapath` of `tests/support/datapath_host.rs`): the lowering marks the adders and the pass chooses
//! their architecture with a trial map on the sky130 library set and the constraints of the
//! `SDC:` file (named relative to the case). The printed result is the Bit IR, then the notes and
//! one `// region ...` line for each adder region. The function check proves the Bit IR after the
//! pass equal to the lowered one (`sc-check`, paired by port name). The options of `datapath`
//! are its knobs (`datapath{force=["top.add0=ripple"]}`). The line may also be
//! `word(lower),bit(tree_arrival)` or `word(lower),bit(tree_arrival,datapath)`: the pass
//! `tree_arrival` builds the counter trees of the sum regions again first (its options are knobs
//! `datapath.*` too), and the printed result has one line of its counts and, for each input port,
//! the most gates from it to an output. The faults of a `MUTATE:` line are those of
//! `sc_opt::hooks::DatapathFault` and `TreeFault`.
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

#[path = "../../sc-synth/tests/shared/sdc.rs"]
mod sdc;

#[path = "support/datapath_host.rs"]
mod datapath_host;

#[path = "support/relax_host.rs"]
mod relax_host;

#[path = "support/netlist_host.rs"]
mod netlist_host;

#[path = "support/late_cofactor_host.rs"]
mod late_cofactor_host;

#[path = "../../sc-synth/tests/shared/case_checks.rs"]
mod case_checks;

use case_checks::{bit_same_function, failure, lib_set, read_failure};
use craft_lit::{Case, Failure, Outcome, run_case};
use datapath_host::run_datapath;
use datatest_stable::Utf8Path;
use late_cofactor_host::run_late;
use sc_opt::hooks::{DatapathFault, Fault, LateCofactorFault, RelaxFault, TreeFault};
use sc_synth::host::{BitText, WordText};

fn fault_of(name: Option<&str>) -> Result<Option<Fault>, Failure> {
    let f: Fault = match name {
        None => return Ok(None),
        Some("datapath.no_corners") => DatapathFault::NoCorners.into(),
        Some("datapath.profile_for_met") => DatapathFault::ProfileForMet.into(),
        Some("datapath.profile_ignores_arrivals") => DatapathFault::ProfileIgnoresArrivals.into(),
        Some("datapath.profile_any_width") => DatapathFault::ProfileAnyWidth.into(),
        Some("datapath.unit_unseeded") => DatapathFault::UnitUnseeded.into(),
        Some("datapath.unit_top_keeps_blocks") => DatapathFault::UnitTopKeepsBlocks.into(),
        Some("datapath.unit_clock_dropped") => DatapathFault::UnitClockDropped.into(),
        Some("datapath.unit_wrong_site_unit") => DatapathFault::UnitWrongSiteUnit.into(),
        Some("datapath.no_serial") => DatapathFault::NoSerial.into(),
        Some("datapath.serial_no_margin") => DatapathFault::SerialNoMargin.into(),
        Some("datapath.serial_chains_free") => DatapathFault::SerialChainsFree.into(),
        Some("datapath.serial_any_gain") => DatapathFault::SerialAnyGain.into(),
        Some("datapath.serial_judge_no_margin") => DatapathFault::SerialJudgeNoMargin.into(),
        Some("datapath.serial_without_period") => DatapathFault::SerialWithoutPeriod.into(),
        Some("datapath.pruned_operands_packed") => DatapathFault::PrunedOperandsPacked.into(),
        Some("datapath.shared_gates_killed") => DatapathFault::SharedGatesKilled.into(),
        Some("datapath.shared_check_blind") => DatapathFault::SharedCheckBlind.into(),
        Some("datapath.shared_full_area") => DatapathFault::SharedFullArea.into(),
        Some("tree_arrival.by_index") => TreeFault::ByIndex.into(),
        Some("tree_arrival.sum_carry_swapped") => TreeFault::SumCarrySwapped.into(),
        Some("tree_arrival.counter_dropped") => TreeFault::CounterDropped.into(),
        Some("tree_arrival.arrivals_ignored") => TreeFault::ArrivalsIgnored.into(),
        Some("tree_arrival.check_skipped") => TreeFault::CheckSkipped.into(),
        Some("tree_arrival.stale_roles") => TreeFault::StaleRoles.into(),
        Some("tree_arrival.no_judgement") => TreeFault::NoJudgement.into(),
        Some("relax_area.no_margin") => RelaxFault::NoMargin.into(),
        Some("relax_area.margin_in_ps") => RelaxFault::MarginInPs.into(),
        Some("relax_area.no_endpoint_check") => RelaxFault::NoEndpointCheck.into(),
        Some("relax_area.no_clock_check") => RelaxFault::NoClockCheck.into(),
        Some("relax_area.no_skip") => RelaxFault::NoSkip.into(),
        Some("relax_area.keep_adders") => RelaxFault::KeepAdders.into(),
        Some("relax_area.no_script") => RelaxFault::NoScript.into(),
        Some("relax_area.no_dc") => RelaxFault::NoDc.into(),
        Some("relax_area.no_expand_xor") => RelaxFault::NoExpandXor.into(),
        Some("relax_area.no_fx_note") => RelaxFault::NoFxNote.into(),
        Some("relax_area.no_own_slack") => RelaxFault::NoOwnSlack.into(),
        Some("relax_area.any_region") => RelaxFault::AnyRegion.into(),
        Some("relax_area.dc_with_regions") => RelaxFault::DcWithRegions.into(),
        Some("relax_area.regions_any_slack") => RelaxFault::RegionsAnySlack.into(),
        Some(other) => {
            return Err(Failure {
                code: String::new(),
                message: format!("no pass of this harness has the fault `{other}`"),
                bad_request: true,
            });
        }
    };
    Ok(Some(f))
}

fn datapath_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let fault = fault_of(name)?;
    // The pass reads its faults once, on this thread, before any parallel work.
    let _armed = fault.map(sc_opt::hooks::arm);
    let text = WordText::read(&case.input, path.as_str()).map_err(|d| read_failure(&d))?;
    let sdc = sdc::case_sdc(path, case)?;
    if case.run.contains("relax_area") {
        let made = relax_host::run_relax(
            &text,
            &case.run,
            sdc.as_ref().map(|(t, f)| (t.as_str(), f.as_str())),
            lib_set(),
        )
        .map_err(|d| failure(&d))?;
        return Ok(Outcome {
            function: bit_same_function(&made.before, &made.after, false),
            printed: made.print(),
            reference: Ok(()),
        });
    }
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
        "late_cofactor.fanout_free" => LateCofactorFault::FanoutFree,
        "late_cofactor.fanout_per_root" => LateCofactorFault::FanoutPerRoot,
        "late_cofactor.margin_ignored" => LateCofactorFault::MarginIgnored,
        "late_cofactor.margin_in_ps" => LateCofactorFault::MarginInPs,
        "late_cofactor.no_root_note_dropped" => LateCofactorFault::NoRootNoteDropped,
        "late_cofactor.zero_root_note_kept" => LateCofactorFault::ZeroRootNoteKept,
        "late_cofactor.no_period_note_dropped" => LateCofactorFault::NoPeriodNoteDropped,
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

fn late_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let fault = name.map(late_fault).transpose()?;
    let text = BitText::read(&case.input, path.as_str()).map_err(|d| read_failure(&d))?;
    let sdc = sdc::case_sdc(path, case)?;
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
