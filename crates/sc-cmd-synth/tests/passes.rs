//! The pass tests on IR text for the passes of this crate: one test for each case file under
//! `tests/passes/`, named by its path (`datatest-stable`, its own process because of the
//! harness). The case format, the checker and the blessing are the ones of `sc-synth`
//! (`sc-lit`; page "Writing pass tests"); only the host differs: `sc_cmd_synth::host` runs the
//! passes of this crate.
//!
//! A `.sn` case holds a `RUN:` line (`netlist(uniquify)`), the netlist text (`sc.netlist 1`, the
//! library lines and structural Verilog, read by `sc_libbuild::netlist_text`) and `CHECK`
//! lines. The function check of a case is the self-check of the pass (it runs in every case);
//! for `uniquify` the runner also requires that no module has more than one instance in the
//! result.
//!
//! A `.sw` case is a Word IR text whose `RUN:` line is `word(lower),bit(datapath)`
//! (`sc_cmd_synth::host::run_datapath`): the lowering marks the adders and the pass chooses
//! their architecture with a trial map on the sky130 library set and the constraints of the
//! `SDC:` file (named relative to the case). The printed result is the Bit IR, then the notes and
//! one `// region ...` line for each adder region. The function check proves the Bit IR after the
//! pass equal to the lowered one (`sc-check`, paired by port name). The options of `datapath`
//! are its knobs (`datapath{force=["top.add0=ripple"]}`).

#![allow(
    dead_code,
    reason = "the checks are shared with the case binary of `sc-synth`"
)]

#[path = "../../sc-synth/tests/shared/case_checks.rs"]
mod case_checks;

use case_checks::{bit_same_function, failure, lib_set, one_instance_each, read_failure};
use datatest_stable::Utf8Path;
use sc_cmd_synth::host::{run_datapath, run_netlist};
use sc_libbuild::netlist_text::NetlistText;
use sc_lit::{Case, Failure, Outcome, run_case};
use sc_synth::host::WordText;

fn netlist_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    if name.is_some() {
        return Err(Failure {
            code: String::new(),
            message: "uniquify has no fault hook: a case has no `MUTATE:` line".to_owned(),
            bad_request: true,
        });
    }
    let base = path.parent().map_or_else(
        || std::path::PathBuf::from("."),
        |p| p.as_std_path().to_path_buf(),
    );
    let mut text =
        NetlistText::read(&case.input, path.as_str(), &base).map_err(|d| read_failure(&d))?;
    run_netlist(text.db_mut(), &case.run).map_err(|d| failure(&d))?;
    let printed = text.print().map_err(|d| failure(&d))?;
    Ok(Outcome {
        function: one_instance_each(&printed),
        printed,
        reference: Ok(()),
    })
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature the datatest harness calls"
)]
fn netlist_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &|c, m| {
        netlist_run(path, c, m)
    })?)
}

fn datapath_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    if name.is_some() {
        return Err(Failure {
            code: String::new(),
            message: "datapath has no fault hook: a case has no `MUTATE:` line".to_owned(),
            bad_request: true,
        });
    }
    let text = WordText::read(&case.input, path.as_str()).map_err(|d| read_failure(&d))?;
    let sdc = case
        .sdc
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
        .transpose()?;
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

datatest_stable::harness! {
    { test = netlist_case, root = "tests/passes", pattern = r"^.*\.sn$" },
    { test = datapath_case, root = "tests/passes", pattern = r"^.*\.sw$" },
}
