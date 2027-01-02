//! The link of a half in VHDL with one in `SystemVerilog`: a library cell that both use, through
//! the lowering of both readers. `crates/craft-frontend/tests/it/link.rs` has the rest of the link.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::{BTreeMap, BTreeSet};

use craft_db::LibSet;
use craft_db::library::{ArcKind, Nldm, Sense, TimingArc};
use craft_downto::{Library, Options, Source, word};
use craft_frontend::exchange::build::ExBuilder;
use craft_frontend::lower::{LowerOptions, lower_black_boxes};
use craft_frontend::{link, mixed::Lang};
use craft_word::import::ports;
use craft_word::{MemberOf, OpKind, WModuleId, WordIr};

use crate::libs::{cell, entry, library};
use crate::word::{print, top};

/// A cell with two pads. `A` reaches `Y` and `B` reaches `Q`.
fn libs() -> LibSet {
    let mut io = cell("IOB", "A:i AUX:p B:i IO:p Q:o Y:o");
    let arc = |from, to| TimingArc {
        from,
        to,
        kind: ArcKind::Combinational,
        sense: Sense::Non,
        when: None,
        tables: Nldm::default().into(),
        fit: None,
        sdf: None,
    };
    io.arcs = vec![arc(0, 5), arc(2, 4)];
    library(vec![io])
}

fn half(lang: Lang, ir: WordIr) -> link::Half {
    link::Half {
        lang,
        ir,
        calls: Vec::new(),
        roots: Vec::new(),
    }
}

/// The entity `top` with an instance `u` of a component of the cell. The component has the ports
/// `ports`, each on the port `v_<name>` of the entity.
fn vhdl(ports: &[(&str, &str)]) -> link::Half {
    let list = |prefix: &str| {
        let each = ports.iter();
        let each = each.map(|(name, mode)| format!("{prefix}{name} : {mode} std_logic"));
        each.collect::<Vec<_>>().join("; ")
    };
    let map: Vec<String> = (ports.iter())
        .map(|(name, _)| format!("{name} => v_{name}"))
        .collect();
    let text = top(
        &list("v_"),
        &format!("component iob is port ({}); end component;", list("")),
        &format!("u : iob port map ({});", map.join(", ")),
    );
    let libs = libs();
    let options = Options {
        library: Library {
            libs: Some(&libs),
            black_boxes: &[],
        },
        ..Options::default()
    };
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let found = word(&[source], "work", "top", options);
    half(
        Lang::Vhdl,
        found.unwrap_or_else(|e| panic!("{text}\n{e:#?}")).ir,
    )
}

/// The module `t` with an instance `u` of the cell: by its name, or of a module that stands for it
/// and has the ports `ports`, each on the port `s_<name>` of `t`.
fn sv(ports: &[(&str, &str)], by_name: bool) -> link::Half {
    let mut b = ExBuilder::new();
    let bit = b.bits(1, false, false);
    if !by_name {
        let mut m = b.module("pad_cell");
        for (name, mode) in ports {
            match *mode {
                "in" => m.input(name, bit),
                "out" => m.output(name, bit),
                _ => m.inout(name, bit),
            };
        }
        m.done();
    }
    let mut m = b.module("t");
    let mut conns = Vec::new();
    for (name, mode) in ports {
        let signal = format!("s_{name}");
        let var = match *mode {
            "in" => m.input(&signal, bit),
            "out" => m.output(&signal, bit),
            _ => m.inout(&signal, bit),
        };
        conns.push((*name, Some(m.refv(var))));
    }
    if by_name {
        m.inst_library("u", "IOB", &conns);
    } else {
        let conns: Vec<_> = conns.iter().map(|c| c.1).collect();
        m.inst("u", 0, &conns);
    }
    m.done();
    let ex = b.finish(&[u32::from(!by_name)]);
    let options = LowerOptions {
        array_warn_bits: 4096,
        unroll_limit: 65536,
    };
    let boxes = [entry("pad_cell", &[], &[], "IOB")];
    let boxes = if by_name { &[][..] } else { &boxes };
    let found = lower_black_boxes(&ex, &options, Some(&libs()), boxes, &|| Ok(()));
    half(Lang::Sv, found.unwrap_or_else(|d| panic!("{d:#?}")).ir)
}

fn by_name(ir: &WordIr, name: &str) -> WModuleId {
    let mut all = ir.modules().into_iter();
    all.find(|m| ir.module_name(*m) == name).unwrap()
}

/// Each pin of the one instance of the module `m` with the port of `m` that it is on, from the
/// operands, the results and the wires of the Word IR.
fn pins(ir: &WordIr, m: &str) -> Vec<String> {
    let m = by_name(ir, m);
    let ops = ir.ops_of(m);
    let inst = *ops
        .iter()
        .find(|o| ir.op_kind(**o) == OpKind::Inst)
        .unwrap();
    let cell = ports(ir, WModuleId::new(ir.op_attr(inst)[0]));
    let own = ports(ir, m);
    let of_kind = |kind| ops.iter().filter(move |o| ir.op_kind(**o) == kind);
    let sources: BTreeMap<u32, &str> = of_kind(OpKind::Input)
        .zip(&own[0])
        .map(|(o, (name, _))| (ir.op_results(*o).start, *name))
        .collect();
    let mut out = Vec::new();
    for ((pin, _), v) in cell[0].iter().zip(ir.op_args(inst)) {
        out.push(format!("{pin} {}", sources[&v.raw()]));
    }
    for (o, (name, _)) in of_kind(OpKind::Output).zip(&own[1]) {
        let k = ir.op_args(*o)[0].raw() - ir.op_results(inst).start;
        out.push(format!("{} {name}", cell[1][k as usize].0));
    }
    for wire in ir.attach_entries(m) {
        let mut ends = [""; 2];
        for member in &wire.members {
            match member.of {
                MemberOf::Port { port } => ends[1] = own[2][port as usize].0,
                MemberOf::Pin { inst: of, pin } => {
                    assert_eq!(of, inst);
                    ends[0] = cell[2][pin as usize].0;
                }
                other => panic!("{other:?}"),
            }
        }
        out.push(ends.join(" "));
    }
    out.sort();
    out
}

/// What [`pins`] is to be: every pin of `ports` on the port of its name.
fn straight(prefix: &str, ports: &[(&str, &str)]) -> Vec<String> {
    let each = ports
        .iter()
        .map(|(name, _)| format!("{name} {prefix}{name}"));
    each.collect::<BTreeSet<_>>().into_iter().collect()
}

/// For each output of the cell the inputs that reach it.
fn paths(ir: &WordIr) -> Vec<(String, Vec<String>)> {
    let text = print(ir);
    let cell = text.split("library \"IOB\" {\n").nth(1).unwrap();
    let cell = cell.split("\n}").next().unwrap();
    let name = |line: &str| line.split('"').nth(1).unwrap().to_owned();
    let inputs: Vec<String> = cell
        .lines()
        .filter(|l| l.contains(" = input "))
        .map(name)
        .collect();
    let mut out: Vec<_> = cell
        .lines()
        .filter(|l| l.contains(" = output "))
        .map(|l| {
            let reads = l.rsplit('"').next().unwrap().split(" : ").next().unwrap();
            let reads = reads.split(',').map(str::trim).filter(|v| !v.is_empty());
            let reads = reads.map(|v| inputs[v[1..].parse::<usize>().unwrap()].clone());
            (name(l), reads.collect())
        })
        .collect();
    out.sort();
    out
}

/// Every order and subset of the ports that the two halves can have for one cell: each pin is on
/// the signal of its name after the link, whichever half is the first, and the paths through the
/// cell are those of its arcs.
#[test]
fn a_cell_of_both_halves_has_its_pins_by_name() {
    type Ports = &'static [(&'static str, &'static str)];
    let (a, b) = (("A", "in"), ("B", "in"));
    let (q, y) = (("Q", "out"), ("Y", "out"));
    let (aux, io) = (("AUX", "inout"), ("IO", "inout"));
    let orders: [Ports; 6] = [
        Box::leak(Box::new([a, b, io, aux, q, y])),
        Box::leak(Box::new([y, aux, b, q, io, a])),
        Box::leak(Box::new([io, b, y, a])),
        Box::leak(Box::new([b, aux, q, a])),
        Box::leak(Box::new([b, a])),
        Box::leak(Box::new([q, a, y, b])),
    ];
    let mut runs = 0;
    for of_sv in orders {
        // The name of a cell in `SystemVerilog` reaches no pad.
        let has_pad = of_sv.iter().any(|p| p.1 == "inout");
        for is_named in [false, true] {
            if is_named && has_pad {
                continue;
            }
            for of_vhdl in orders {
                for vhdl_first in [false, true] {
                    let mut halves = [sv(of_sv, is_named), vhdl(of_vhdl)];
                    if vhdl_first {
                        halves.reverse();
                    }
                    let out = link::link(&halves).unwrap_or_else(|d| panic!("{d:#?}"));
                    let what = format!("{of_sv:?} {is_named} {of_vhdl:?}\n{}", print(&out.ir));
                    let regions = craft_db::Design::new().dp_regions.clone();
                    let options = craft_word::VerifyOptions::structural(0);
                    let report = craft_word::verify(&out.ir, &regions, &options);
                    assert!(report.is_ok(), "{what}{:#?}", report.diags);
                    assert_eq!(out.ir.modules().len(), 3, "{what}");
                    assert_eq!(pins(&out.ir, "t"), straight("s_", of_sv), "{what}");
                    // A basic identifier of VHDL has no case, and the Word IR has it in lower case.
                    let want = straight("V_", of_vhdl);
                    let found = pins(&out.ir, "top").into_iter();
                    let found: Vec<_> = found.map(|p| p.to_uppercase()).collect();
                    assert_eq!(found, want, "{what}");
                    let path = |to: &str, from: &str| (to.to_owned(), vec![from.to_owned()]);
                    assert_eq!(paths(&out.ir), [path("Q", "B"), path("Y", "A")], "{what}");
                    runs += 1;
                }
            }
        }
    }
    assert_eq!(runs, (6 + 2) * 6 * 2);
}
