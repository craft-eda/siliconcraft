//! `io.write_sdf` on a small sky130 netlist with escaped and hierarchical names (needs
//! `SC_SKY130_HD`).

#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::path::Path;

use craft_api::knob::Knobs as _;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

/// A block with escaped names (a dot, a bracket, a dollar) inside an instance whose name has a
/// bracket, and a gate of the top whose name has the flat divider.
const NETLIST: &str = "module blk (a, clk, y);
  input a; input clk; output y;
  wire \\n$1[0] ;
  sky130_fd_sc_hd__inv_1 \\i.nv (.A(a), .Y(\\n$1[0] ));
  sky130_fd_sc_hd__dfxtp_1 \\q[0] (.CLK(clk), .D(\\n$1[0] ), .Q(y));
endmodule
module top (a, clk, y);
  input a; input clk; output y;
  wire w;
  sky130_fd_sc_hd__inv_1 \\u/x (.A(a), .Y(w));
  blk \\blk[1] (.a(w), .clk(clk), .y(y));
endmodule
";

const SDC: &str = "create_clock -name clk -period 10 [get_ports clk]
set_input_delay 1 -clock clk [get_ports a]
set_output_delay 1 -clock clk [get_ports y]
set_load 0.01 [get_ports y]
";

fn session(dir: &Path) -> Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in sc_timing::SdfKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let v = dir.join("in.v");
    std::fs::write(&v, NETLIST).unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let s = dir.join("in.sdc");
    std::fs::write(&s, SDC).unwrap();
    run(&reg, "io.read_sdc", &mut ctx, json!({"files": [s]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn write_sdf(ctx: &mut Ctx, p: Value) -> Result<Value, craft_api::diag::Diagnostic> {
    run(&standard(), "io.write_sdf", ctx, p)
}

/// The message of the first diagnostic of `code` the last run gave.
fn note_of(ctx: &mut Ctx, code: &str) -> String {
    let (d, _) = ctx.env.events.take_sorted();
    d.iter()
        .find(|(_, _, d)| d.code().as_str() == code)
        .map_or_else(|| panic!("no {code}"), |(_, _, d)| d.message.clone())
}

/// The segments of an SDF path: split at the divider that is not escaped, each unescaped.
fn segments(path: &str, divider: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut it = path.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            out.last_mut().unwrap().push(it.next().unwrap());
        } else if c == divider {
            out.push(String::new());
        } else {
            out.last_mut().unwrap().push(c);
        }
    }
    out
}

/// Every instance of the SDF file is an instance of the netlist that `io.write_verilog` wrote,
/// by the same names and of the same cell, and every leaf instance of the netlist is in the file.
#[test]
fn every_sdf_instance_is_an_instance_of_the_written_netlist() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(dir.path());
    let reg = standard();
    let vfile = dir.path().join("out.v");
    run(
        &reg,
        "io.write_verilog",
        &mut ctx,
        json!({"out": vfile, "hierarchy": "stored"}),
    )
    .unwrap();
    for divider in ["/", "."] {
        ctx.env.knobs.insert(
            "sdf.divider".to_owned(),
            craft_api::knob::KnobValue::Str(divider.to_owned()),
        );
        let sfile = dir.path().join("out.sdf");
        let out = write_sdf(&mut ctx, json!({"path": sfile})).unwrap();
        // Two inverters and the clock to output path of the flop.
        assert_eq!(out["iopaths"], 3, "{out}");
        let text = std::fs::read_to_string(&sfile).unwrap();
        let sdf = sc_sdf::testing::parse(&text).unwrap();
        let bytes = std::fs::read(&vfile).unwrap();
        let (net, _) = craft_verilog::read(&bytes, "out.v").unwrap();
        let modules: BTreeMap<&str, &craft_verilog::model::Module> =
            net.modules.iter().map(|m| (m.text(m.name), m)).collect();
        let sep = divider.chars().next().unwrap();
        let mut seen = Vec::new();
        for cell in &sdf.cells {
            let sc_sdf::Instance::Path(p) = &cell.instance else {
                continue;
            };
            let mut module = modules["top"];
            let segs = segments(p, sep);
            let mut master = String::new();
            for (k, s) in segs.iter().enumerate() {
                let inst = module
                    .insts
                    .iter()
                    .find(|i| module.text(i.name) == s)
                    .unwrap_or_else(|| panic!("{p}: no instance `{s}` in the written netlist"));
                master = module.text(inst.master).to_owned();
                if k + 1 < segs.len() {
                    module = modules[master.as_str()];
                }
            }
            assert_eq!(master, cell.celltype, "{p}");
            seen.push(segs);
        }
        // The ends of every interconnect are a pin of a written instance or a port of the top.
        let mut ends = 0;
        for cell in &sdf.cells {
            for e in &cell.entries {
                let sc_sdf::Entry::Interconnect { from, to, .. } = e else {
                    continue;
                };
                for end in [from, to] {
                    let segs = segments(end, sep);
                    if let [port] = segs.as_slice() {
                        let top = modules["top"];
                        assert!(top.ports.iter().any(|p| top.text(*p) == port), "{end}");
                    } else {
                        let mut module = modules["top"];
                        for (k, s) in segs[..segs.len() - 1].iter().enumerate() {
                            let inst = module
                                .insts
                                .iter()
                                .find(|i| module.text(i.name) == s)
                                .unwrap_or_else(|| panic!("{end}: no instance `{s}`"));
                            if k + 2 < segs.len() {
                                module = modules[module.text(inst.master)];
                            }
                        }
                    }
                    ends += 1;
                }
            }
        }
        assert!(ends >= 8, "interconnect ends were checked: {ends}");
        seen.sort();
        let want: Vec<Vec<String>> = vec![
            vec!["blk[1]".into(), "i.nv".into()],
            vec!["blk[1]".into(), "q[0]".into()],
            vec!["u/x".into()],
        ];
        assert_eq!(seen, want, "divider {divider}");
        // The dividers inside a name are escaped, so a path has the divider between levels only.
        assert!(text.contains(&format!("blk\\[1\\]{divider}")), "{text}");
    }
}

/// With no corner named the file has single values and a note says so; with one named the
/// same; with two a note names the empty place.
#[test]
fn a_missing_corner_is_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(dir.path());
    let f = dir.path().join("a.sdf");
    let out = write_sdf(&mut ctx, json!({"path": f})).unwrap();
    assert_eq!(out["single_values"], true, "{out}");
    let note = note_of(&mut ctx, "TIM0808");
    assert!(note.contains("no corner is named"), "{note}");
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(!text.contains(':'), "single values have no triple: {text}");

    let out = write_sdf(
        &mut ctx,
        json!({"path": f, "min_corner": "tt", "max_corner": "tt"}),
    )
    .unwrap();
    assert_eq!(out["single_values"], false, "{out}");
    assert_eq!(out["corners"]["typ"], Value::Null);
    let note = note_of(&mut ctx, "TIM0808");
    assert!(note.contains("typ"), "{note}");
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains("::"), "the middle place is empty: {text}");

    let e = write_sdf(
        &mut ctx,
        json!({"path": f, "min_corner": "nope", "max_corner": "tt"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0807");
}

/// Scenarios in two modes need a `mode`; naming one writes it, naming another that does not
/// exist is refused, and a failed run leaves no file.
#[test]
fn several_modes_need_a_mode() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(dir.path());
    // A second constraint file in the mode `scan`, and one scenario for each mode.
    let reg = standard();
    let s2 = dir.path().join("scan.sdc");
    std::fs::write(&s2, SDC).unwrap();
    run(
        &reg,
        "io.read_sdc",
        &mut ctx,
        json!({"files": [s2], "mode": "scan"}),
    )
    .unwrap();
    run(
        &reg,
        "timing.scenarios",
        &mut ctx,
        json!({"scenarios": [
            {"name": "d", "corner": "tt", "mode": "default", "checks": ["setup", "hold"]},
            {"name": "s", "corner": "tt", "mode": "scan", "checks": ["setup", "hold"]},
        ]}),
    )
    .unwrap();
    let f = dir.path().join("m.sdf");
    let e = write_sdf(&mut ctx, json!({"path": f})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1445");
    assert!(
        e.message.contains("default") && e.message.contains("scan"),
        "{}",
        e.message
    );
    assert!(!f.exists());
    let out = write_sdf(&mut ctx, json!({"path": f, "mode": "scan"})).unwrap();
    assert_eq!(out["mode"], "scan", "{out}");
    assert!(f.exists());
    std::fs::remove_file(&f).unwrap();
    let e = write_sdf(&mut ctx, json!({"path": f, "mode": "nope"})).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0820");
    assert!(!f.exists());
}

/// The file is the same at 1 and 8 threads of the session, byte for byte.
#[test]
fn the_file_does_not_depend_on_the_threads() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(dir.path());
    let a = dir.path().join("a.sdf");
    write_sdf(
        &mut ctx,
        json!({"path": a, "min_corner": "tt", "max_corner": "tt"}),
    )
    .unwrap();
    let b = dir.path().join("b.sdf");
    craft_kernel::run_at(8, || {
        write_sdf(
            &mut ctx,
            json!({"path": b, "min_corner": "tt", "max_corner": "tt"}),
        )
        .unwrap()
    })
    .unwrap();
    assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
}
