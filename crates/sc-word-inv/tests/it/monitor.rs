//! The monitor: binding errors (no tools needed) and the model of a bound monitor.

use sc_word_inv::build;

use crate::designs::{FIFO, MON_FIFO, MON_READS_D, MON_STICKY, TWO_REGS, mon_not5};
use crate::harness::{mon_spec, mons_spec, read};

fn codes_of(design: &str, top: &str, mon: &str) -> Vec<(String, String)> {
    let ir = read(design);
    match build(&ir, &mon_spec(top, "clk", "rst", false, mon)) {
        Ok(_) => Vec::new(),
        Err(d) => d
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect(),
    }
}

fn one(design: &str, top: &str, mon: &str) -> (String, String) {
    let mut v = codes_of(design, top, mon);
    assert_eq!(v.len(), 1, "{v:#?}");
    v.remove(0)
}

#[test]
fn a_bound_monitor_builds() {
    let ir = read(FIFO);
    let m = build(&ir, &mon_spec("fifo2", "clk", "rst", false, MON_FIFO))
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(m.aig.bads().len(), 1);
    assert!(m.ok.is_none(), "no assumption, no ok latch");
}

#[test]
fn a_register_that_does_not_exist_is_refused() {
    let (c, msg) = one(TWO_REGS, "tworegs", &mon_not5("reg:nope[3:0]"));
    assert_eq!(c, "WIV0006");
    assert!(
        msg.contains("`reg:nope[3:0]`") && msg.contains("no register"),
        "{msg}"
    );
}

#[test]
fn a_name_without_a_kind_is_refused() {
    let (c, msg) = one(TWO_REGS, "tworegs", &mon_not5("r[3:0]"));
    assert_eq!(c, "WIV0006");
    assert!(msg.contains("not `reg:<path>`"), "{msg}");
}

#[test]
fn an_unknown_kind_is_refused() {
    let (c, msg) = one(TWO_REGS, "tworegs", &mon_not5("wire:r[3:0]"));
    assert_eq!(c, "WIV0006");
    assert!(msg.contains("not `reg:<path>`"), "{msg}");
}

#[test]
fn a_port_that_does_not_exist_is_refused() {
    let (c, msg) = one(TWO_REGS, "tworegs", &mon_not5("in:zz"));
    assert_eq!(c, "WIV0006");
    assert!(msg.contains("no input port `zz`"), "{msg}");
}

#[test]
fn the_clock_has_no_value() {
    let text = mon_not5("in:clk")
        .replace("i4", "i1")
        .replace("0x5 : i1", "0x1 : i1");
    let ir = read(TWO_REGS);
    let d = build(&ir, &mon_spec("tworegs", "clk", "rst", false, &text))
        .err()
        .unwrap_or_default();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "WIV0006");
    assert!(
        d[0].message.contains("clock port has none"),
        "{}",
        d[0].message
    );
}

#[test]
fn bits_past_the_end_are_refused() {
    let (c, msg) = one(TWO_REGS, "tworegs", &mon_not5("reg:r[3:0]@5:2"));
    assert_eq!(c, "WIV0006");
    assert!(msg.contains("past the 4 bits"), "{msg}");
}

#[test]
fn a_width_that_differs_is_refused() {
    let (c, msg) = one(TWO_REGS, "tworegs", &mon_not5("reg:r[3:0]@2:0"));
    assert_eq!(c, "WIV0007");
    assert!(msg.contains("has 4 bits, its binding 3"), "{msg}");
}

#[test]
fn a_monitor_with_a_register_builds_and_adds_latches() {
    let ir = read(TWO_REGS);
    let plain = build(
        &ir,
        &mon_spec("tworegs", "clk", "rst", false, &mon_not5("reg:r[3:0]")),
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let m = build(&ir, &mon_spec("tworegs", "clk", "rst", false, MON_STICKY))
        .unwrap_or_else(|d| panic!("{d:#?}"));
    // The register `D` of the monitor: four more latches, named by their own leaf.
    assert_eq!(m.aig.latches().len(), plain.aig.latches().len() + 4 + 1);
    let info = m.monitor.as_ref().unwrap_or_else(|| panic!("no monitor"));
    assert_eq!(info.layout.regs.len(), 1);
    assert_eq!(info.layout.regs[0].path, "inst_u_mon.D_3_0");
    assert_eq!(
        m.latches
            .values()
            .filter(|b| b.reg >= m.layout.regs.len())
            .count(),
        4
    );
}

#[test]
fn a_monitor_register_of_another_monitor_is_read_by_name() {
    let ir = read(TWO_REGS);
    let s = mons_spec(
        "tworegs",
        "clk",
        "rst",
        false,
        &[(MON_STICKY, "mon"), (MON_READS_D, "mon2")],
    );
    let m = build(&ir, &s).unwrap_or_else(|d| panic!("{d:#?}"));
    let info = m.monitor.as_ref().unwrap_or_else(|| panic!("no monitor"));
    // The register is exposed by an extra output in the text of the composition only.
    assert!(info.text.contains("sc_r0"), "{}", info.text);
    assert_eq!(info.layout.regs.len(), 1);
}

#[test]
fn a_monitor_register_that_does_not_exist_is_refused() {
    let ir = read(TWO_REGS);
    let text = MON_READS_D.replace("mon:mon.D[3:0]", "mon:mon.E[3:0]");
    let s = mons_spec(
        "tworegs",
        "clk",
        "rst",
        false,
        &[(MON_STICKY, "mon"), (&text, "mon2")],
    );
    let d = build(&ir, &s).err().unwrap_or_default();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "WIV0006");
    assert!(
        d[0].message.contains("no register `E[3:0]`"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_bit_range_of_a_monitor_register_is_refused() {
    let ir = read(TWO_REGS);
    let text = r#"sc.word 1
module "mon2" {
  %0 = input "mon:mon.D[3:0]@1:0" : i2
  %1 = const 0x1 : i2
  %2 = icmp ne %0, %1 : i1
  output "p" %2
}
"#;
    let s = mons_spec(
        "tworegs",
        "clk",
        "rst",
        false,
        &[(MON_STICKY, "mon"), (text, "mon2")],
    );
    let d = build(&ir, &s).err().unwrap_or_default();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "WIV0006");
    assert!(
        d[0].message.contains("without a bit range"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_monitor_without_a_property_is_refused() {
    let text = r#"sc.word 1
module "mon" {
  %0 = input "reg:v0" : i1
  output "assume_x" %0
}
"#;
    let (c, msg) = one(FIFO, "fifo2", text);
    assert_eq!(c, "WIV0009");
    assert!(msg.contains("no output that is a property"), "{msg}");
}

#[test]
fn a_module_named_like_the_design_is_refused() {
    let text = MON_FIFO.replace("\"mon\"", "\"fifo2\"");
    let ir = read(FIFO);
    let s = mons_spec("fifo2", "clk", "rst", false, &[(&text, "fifo2")]);
    let d = build(&ir, &s).err().unwrap_or_default();
    assert!(d.iter().any(|d| d.code().as_str() == "WIV0010"), "{d:#?}");
}
