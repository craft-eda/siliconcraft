//! The two-domain sky130 test design reads as a hierarchy with its named cells.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_testdata::TWO_DOMAIN_TOP_V;

#[test]
fn the_two_domain_netlist_reads() {
    let (n, diags) = craft_verilog::read(TWO_DOMAIN_TOP_V.as_bytes(), "top.v").unwrap();
    assert!(diags.is_empty(), "{diags:?}");
    let names: Vec<&str> = n.modules.iter().map(|m| m.text(m.name)).collect();
    assert_eq!(names, ["sw_block", "top"]);
    let cells = |m: usize| -> Vec<(&str, &str)> {
        let m = &n.modules[m];
        m.insts
            .iter()
            .map(|i| (m.text(i.name), m.text(i.master)))
            .collect()
    };
    let top = cells(1);
    for want in [
        ("u_sw", "sw_block"),
        ("u_iso_y0", "sky130_fd_sc_hd__lpflow_inputiso0n_1"),
        ("u_iso_y1", "sky130_fd_sc_hd__lpflow_inputiso0n_1"),
        ("u_ls_y0", "sky130_fd_sc_hd__lpflow_lsbuf_lh_isowell_4"),
    ] {
        assert!(top.contains(&want), "{want:?} not in {top:?}");
    }
    let flops = |c: &[(&str, &str)]| {
        c.iter()
            .filter(|c| c.1 == "sky130_fd_sc_hd__dfxtp_1")
            .count()
    };
    assert_eq!(flops(&top), 3);
    assert_eq!(flops(&cells(0)), 2);
}
