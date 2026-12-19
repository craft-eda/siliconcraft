//! The monitor: binding errors (no tools needed) and the model of a bound monitor.

use sc_word_inv::build;

use crate::designs::{FIFO, MON_FIFO, TWO_REGS, mon_not5};
use crate::harness::{mon_spec, read};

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
fn a_monitor_with_a_register_is_refused() {
    let text = r#"sc.word 1
module "mon" {
  %0 = input "clk" : i1
  %1 = input "reg:v0" : i1
  %2 = reg "h" %0, %1 : i1
  output "ok" %2
}
"#;
    let v = codes_of(FIFO, "fifo2", text);
    assert!(v.iter().any(|(c, _)| c == "WIV0008"), "{v:#?}");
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
    let mut s = mon_spec("fifo2", "clk", "rst", false, MON_FIFO);
    s.property = sc_word_inv::Property::Module(Box::new(sc_word_inv::Monitor {
        ir: read(&text),
        top: "fifo2".to_owned(),
    }));
    let d = build(&ir, &s).err().unwrap_or_default();
    assert!(d.iter().any(|d| d.code().as_str() == "WIV0010"), "{d:#?}");
}
