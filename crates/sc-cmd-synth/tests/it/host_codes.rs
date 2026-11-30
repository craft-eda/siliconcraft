//! The codes of the pass test host of this crate (`sc_cmd_synth::host`): each is raised by one
//! case and the message names it.
#![allow(clippy::unwrap_used, reason = "tests")]

use sc_api::diag::Diagnostic;
use sc_cmd_synth::host::{run_datapath, run_netlist};
use sc_libbuild::netlist_text::NetlistText;
use sc_synth::host::WordText;

use crate::case_checks::lib_set;

const WORD: &str = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  %2 = add %0, %1 : i4\n  output \"y\" %2\n}\n";

fn netlist(db_text: &str) -> NetlistText {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let libs = format!("{manifest}/../sc-synth/tests/libs");
    let text = format!(
        "sc.netlist 1\nliberty {libs}/ties.lib\ntech_lef {libs}/ties.tlef\ncell_lef {libs}/buf_1.lef\ncell_lef {libs}/inv_1.lef\ncell_lef {libs}/conb_1.lef\n{db_text}"
    );
    NetlistText::read(&text, "t.sn", std::path::Path::new(".")).unwrap()
}

const MODULE: &str = "module top (a, y);\n  input a;\n  output y;\n  sky130_fd_sc_hd__buf_1 g0 (.A(a), .X(y));\nendmodule\n";

fn datapath(pipeline: &str, sdc: Option<(&str, &str)>) -> Diagnostic {
    let text = WordText::read(WORD, "t.sw").unwrap();
    match run_datapath(&text, pipeline, sdc, lib_set()) {
        Ok(_) => panic!("{pipeline}: ran"),
        Err(d) => d,
    }
}

#[test]
fn a_netlist_pipeline_with_a_second_segment_is_syn1507() {
    let mut net = netlist(MODULE);
    let e = run_netlist(net.db_mut(), "netlist(uniquify),bit(dce)").unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1507", "{e:?}");
    assert!(
        e.message.contains("column") && e.message.contains("`bit`"),
        "{}",
        e.message
    );
}

#[test]
fn a_datapath_pipeline_of_other_segments_is_syn1507() {
    let e = datapath("word(lower),bit(datapath),netlist(uniquify)", None);
    assert_eq!(e.code().as_str(), "SYN1507", "{e:?}");
    assert!(
        e.message.contains("is not `word(lower),bit(datapath)`"),
        "{}",
        e.message
    );
}

#[test]
fn constraints_that_do_not_read_are_syn1509_with_the_reason() {
    let e = datapath(
        "word(lower),bit(datapath)",
        Some(("set_input_delay {", "bad.sdc")),
    );
    assert_eq!(e.code().as_str(), "SYN1509", "{e:?}");
    assert!(
        e.message
            .starts_with("the constraints `bad.sdc` do not read: "),
        "{}",
        e.message
    );
}
