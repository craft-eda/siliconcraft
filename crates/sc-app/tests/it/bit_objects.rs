//! The object index of the Bit IR against the netlist source: the names that a constraint finds
//! the ports and the boundary buffers by before the mapping are the names it finds them by after.
#![allow(clippy::unwrap_used, reason = "tests")]

use sc_bit::{BIT, BitIr};
use sc_synth::bit_objects::BitObjects;
use sc_text::glob::Pattern;
use sc_timing::source::netlist::NetlistSource;
use sc_timing::source::{ObjectIndex, QueryKind};
use sc_word::{OpKind, OpSpec, ValueId, WModuleId, WordIr};

use crate::synth_blocks::{call, ctx_of, nary, read_sdc, registry, steps};

/// `leaf(a, b) = a & b`; `top` has the scalar `clk`, the one-bit vector `v` (`input [0:0] v`),
/// the bus `a` of two bits, two instances of `leaf` (`u0` and `u1`) and the outputs `y0`, `y1`
/// and `o` (the bus).
fn design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let port = |ir: &mut WordIr, m, name: &str, width| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        (op, ValueId::new(ir.op_results(op).start))
    };
    let (_, in_a) = port(&mut ir, leaf, "a", 1);
    let (_, in_b) = port(&mut ir, leaf, "b", 1);
    let and = nary(&mut ir, leaf, OpKind::And, &[in_a, in_b]);
    ir.add_op(
        leaf,
        OpSpec::Output {
            name: "y",
            value: and,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let (_, clk) = port(&mut ir, top, "clk", 1);
    let (v_op, v) = port(&mut ir, top, "v", 1);
    ir.set_port_vector(v_op).unwrap();
    let (_, bus) = port(&mut ir, top, "a", 2);
    for k in 0..2 {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name: &name,
                    args: &[clk, v],
                },
                None,
                None,
            )
            .unwrap();
        let y = ValueId::new(ir.op_results(u).start);
        let out = format!("y{k}");
        ir.add_op(
            top,
            OpSpec::Output {
                name: &out,
                value: y,
            },
            None,
            None,
        )
        .unwrap();
    }
    ir.add_op(
        top,
        OpSpec::Output {
            name: "o",
            value: bus,
        },
        None,
        None,
    )
    .unwrap();
    (ir, top)
}

fn names(ix: &dyn ObjectIndex, kind: QueryKind) -> Vec<(String, Vec<String>)> {
    let mut budget = 1 << 20;
    let mut out: Vec<(String, Vec<String>)> = ix
        .find(kind, &Pattern::parse("*"), &mut budget)
        .unwrap()
        .into_iter()
        .map(|o| (ix.name(o), ix.all_names(o)))
        .collect();
    out.sort();
    out
}

#[test]
fn the_names_before_the_mapping_are_the_names_of_the_netlist_source_after_it() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], design());
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name clk -period 10 [get_ports clk]\n\
         create_generated_clock -name g -source [get_ports clk] -divide_by 1 [get_pins u0/y]\n",
    );
    call(&reg, &mut c, "lower", serde_json::json!({})).unwrap();
    let snap = c.db.snapshot();
    let ir: BitIr = snap.design.ext::<BitIr>(&BIT).unwrap().clone();
    drop(snap);
    let top = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == "top")
        .unwrap();
    let before = BitObjects::new(&ir, top, crate::synth_lower::sky130(), None).unwrap();
    steps(&reg, &mut c, &["map"]);
    let snap = c.db.snapshot();
    let after = NetlistSource::new(&snap).unwrap();

    // The ports: scalar `clk`, the one-bit vector `v[0]` (also `v`), the bus bits.
    let ports = names(&before, QueryKind::Port);
    assert_eq!(ports, names(&after, QueryKind::Port));
    assert!(
        ports
            .iter()
            .any(|(n, all)| n == "v[0]" && all == &["v[0]", "v"]),
        "{ports:?}"
    );
    assert!(ports.iter().any(|(n, _)| n == "clk"), "{ports:?}");

    // The boundary buffer of the pin `u0/y`: its output pin by the cell and by the scope.
    let pin = |ix: &dyn ObjectIndex, text: &str| {
        let mut budget = 1 << 20;
        let hits = ix
            .find(QueryKind::Pin, &Pattern::parse(text), &mut budget)
            .unwrap();
        assert_eq!(hits.len(), 1, "{text}");
        (ix.name(hits[0]), ix.all_names(hits[0]))
    };
    let want = pin(&after, "u0/y");
    assert_eq!(want.1.len(), 2, "{want:?}");
    assert_eq!(pin(&before, "u0/y"), want);
    assert_eq!(pin(&before, &want.0), want);
    // The same pin of the other instance has no buffer.
    let mut budget = 1 << 20;
    assert_eq!(
        before
            .find(QueryKind::Pin, &Pattern::parse("u1/y"), &mut budget)
            .unwrap()
            .len(),
        0
    );
    // The cell has the name of the netlist cell.
    let cell = |ix: &dyn ObjectIndex| {
        let mut budget = 1 << 20;
        ix.find(QueryKind::Cell, &Pattern::parse("u0/y$pin"), &mut budget)
            .unwrap()
            .into_iter()
            .map(|o| ix.name(o))
            .collect::<Vec<_>>()
    };
    assert_eq!(cell(&before), ["u0/y$pin"]);
    assert_eq!(cell(&after), ["u0/y$pin"]);
}
