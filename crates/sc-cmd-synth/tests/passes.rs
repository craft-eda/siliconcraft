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

use datatest_stable::Utf8Path;
use sc_api::diag::Diagnostic;
use sc_cmd_synth::host::run_netlist;
use sc_libbuild::netlist_text::NetlistText;
use sc_lit::{Case, Failure, Outcome, run_case};

fn failure(d: &Diagnostic) -> Failure {
    Failure {
        code: d.code().as_str().to_owned(),
        message: d.message.clone(),
        bad_request: false,
    }
}

fn read_failure(ds: &[Diagnostic]) -> Failure {
    ds.first().map_or_else(
        || Failure {
            code: String::new(),
            message: "the text does not read".to_owned(),
            bad_request: false,
        },
        failure,
    )
}

/// Every module of `after` that something instantiates has exactly one instance, by the module
/// and instance names of the Verilog the writer gave.
fn one_instance_each(printed: &str) -> Result<(), String> {
    let mut modules = Vec::new();
    for l in printed.lines() {
        if let Some(rest) = l.strip_prefix("module ") {
            modules.push(rest.split([' ', '(']).next().unwrap_or("").to_owned());
        }
    }
    for m in &modules {
        let n = printed
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                t.split_whitespace().next() == Some(m.as_str())
                    && !t.starts_with("module ")
                    && t.ends_with('(')
            })
            .count();
        if n > 1 {
            return Err(format!("module {m} has {n} instances after the pass"));
        }
    }
    Ok(())
}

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

fn netlist_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &|c, m| {
        netlist_run(path, c, m)
    })?)
}

datatest_stable::harness! {
    { test = netlist_case, root = "tests/passes", pattern = r"^.*\.sn$" },
}
