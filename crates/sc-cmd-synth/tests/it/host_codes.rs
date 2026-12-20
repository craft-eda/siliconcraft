//! The codes of the pass test host of this crate (`sc_cmd_synth::host`): each is raised by one
//! case and the message names it.
#![allow(clippy::unwrap_used, reason = "tests")]

use sc_cmd_synth::host::run_netlist;
use sc_libbuild::netlist_text::NetlistText;

fn netlist(db_text: &str) -> NetlistText {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let libs = format!("{manifest}/../sc-synth/tests/libs");
    let text = format!(
        "sc.netlist 1\nliberty {libs}/ties.lib\ntech_lef {libs}/ties.tlef\ncell_lef {libs}/buf_1.lef\ncell_lef {libs}/inv_1.lef\ncell_lef {libs}/conb_1.lef\n{db_text}"
    );
    NetlistText::read(&text, "t.sn", std::path::Path::new(".")).unwrap()
}

const MODULE: &str = "module top (a, y);\n  input a;\n  output y;\n  sky130_fd_sc_hd__buf_1 g0 (.A(a), .X(y));\nendmodule\n";

#[test]
fn a_netlist_pipeline_with_a_second_segment_is_syn1507() {
    let mut net = netlist(MODULE);
    let e = run_netlist(net.db_mut(), "netlist(uniquify),bit(dce)", None).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1507", "{e:?}");
    assert!(
        e.message.contains("column") && e.message.contains("`bit`"),
        "{}",
        e.message
    );
}
