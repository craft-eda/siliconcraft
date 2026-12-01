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

#![allow(
    dead_code,
    reason = "the checks are shared with the case binary of `sc-synth`"
)]

#[path = "../../sc-synth/tests/shared/case_checks.rs"]
mod case_checks;

use case_checks::{failure, one_instance_each, read_failure};
use datatest_stable::Utf8Path;
use sc_cmd_synth::host::run_netlist;
use sc_libbuild::netlist_text::NetlistText;
use sc_lit::{Case, Failure, Outcome, run_case};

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

datatest_stable::harness! {
    { test = netlist_case, root = "tests/passes", pattern = r"^.*\.sn$" },
}
