//! The cut dump: the AIG of the literals that the map covers, paired with its demands by index.

#![allow(clippy::unwrap_used, reason = "tests; the fixtures are fixed")]

use sc_bit::aiger::{Format, write};
use sc_synth::{CutDump, MapOpts, cut_dump};

use crate::map::{and_design, design, libs, many_modules, match_lib};

fn dump(ir: &sc_bit::BitIr) -> Vec<CutDump> {
    cut_dump(ir, match_lib(), libs(), &MapOpts::default()).unwrap_or_else(|d| panic!("{d:#?}"))
}

/// `o = a & b`, `p = !(a & b)`: two outputs in port order, the second the complement of the
/// first, over the two inputs.
#[test]
fn the_outputs_are_the_demands_in_order() {
    let ir = and_design();
    let cuts = dump(&ir);
    assert_eq!(cuts.len(), 1);
    let c = &cuts[0];
    assert_eq!(c.name, "top");
    assert_eq!(c.aig.inputs.len(), 2);
    assert_eq!(c.aig.ands.len(), 1);
    let and = c.aig.ands[0].lhs;
    // `o` reads the AND, `p` its complement: swapping the order of the outputs fails here.
    assert_eq!(c.aig.outputs, vec![and, and ^ 1]);
    assert_eq!(c.sinks.len(), c.aig.outputs.len());
    assert!(
        c.sinks[0].contains("name") || c.sinks[0].starts_with("Port"),
        "{:?}",
        c.sinks
    );
    assert_ne!(c.sinks[0], c.sinks[1]);
}

/// The count of outputs is the count of demands of every module, flop and cell pins included,
/// and a constant or repeated literal keeps its place.
#[test]
fn the_output_count_is_the_demand_count_of_every_module() {
    for ir in [design(), many_modules()] {
        let cuts = dump(&ir);
        assert_eq!(cuts.len(), ir.modules().len());
        for (c, m) in cuts.iter().zip(ir.modules()) {
            // The serial pieces of `map.rs` give the same demands: map_seq on one module at a
            // time, in module order.
            let map = {
                let mut w = ir.clone();
                sc_synth::take_clock_gates(&mut w, match_lib()).unwrap();
                let mut last = None;
                for k in ir.modules() {
                    let s = sc_synth::map_seq(&mut w, k, match_lib()).unwrap();
                    if k == m {
                        last = Some((s, w.clone()));
                    }
                }
                last.unwrap()
            };
            let demands = sc_synth::map::netlist::demands(&map.1, m, &map.0, libs()).unwrap();
            let (distinct, _) = sc_synth::map::dump::distinct(&demands);
            assert_eq!(c.aig.outputs.len(), distinct.len(), "{}", c.name);
            assert_eq!(c.demand_po.len(), demands.len(), "{}", c.name);
            assert_eq!(c.sinks.len(), demands.len(), "{}", c.name);
        }
    }
    // The module with a constant output and two ports on one literal keeps both outputs.
    let cuts = dump(&design());
    let top = cuts.iter().find(|c| c.name == "top").unwrap();
    assert!(
        top.sinks.iter().any(|s| s.contains("Pin(")),
        "{:?}",
        top.sinks
    );
    assert!(top.aig.outputs.len() < top.sinks.len());
}

/// The bytes of every module are the same at 1 and 8 threads.
#[test]
fn the_dump_is_the_same_at_one_and_eight_threads() {
    let ir = many_modules();
    let run = || {
        dump(&ir)
            .into_iter()
            .map(|c| (c.name, write(&c.aig, Format::Binary).unwrap(), c.sinks))
            .collect::<Vec<_>>()
    };
    let one = sc_kernel::pool(1).unwrap().install(run);
    let eight = sc_kernel::pool(8).unwrap().install(run);
    assert_eq!(one.len(), 25);
    assert_eq!(one, eight);
}

/// Three ports read `a & b`, `a & b` and its complement: three demands, two outputs, and the
/// demands point at them (a mapper given three outputs would build the gate three times).
#[test]
fn a_literal_read_by_several_sinks_is_one_output() {
    let mut ir = sc_bit::BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let and = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, and).unwrap();
    ir.add_output(m, "p", 0, and).unwrap();
    ir.add_output(m, "q", 0, and.not()).unwrap();
    let cuts = dump(&ir);
    let c = &cuts[0];
    assert_eq!(c.sinks.len(), 3);
    assert_eq!(c.aig.outputs.len(), 2, "{:?}", c.aig.outputs);
    assert_eq!(c.demand_po, vec![0, 0, 1]);
    assert_eq!(c.aig.outputs[1], c.aig.outputs[0] ^ 1);
}
