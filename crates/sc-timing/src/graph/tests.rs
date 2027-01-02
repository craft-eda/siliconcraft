//! Tests of the graph: levels, order, loops, nets and determinism.

#![allow(
    clippy::many_single_char_names,
    reason = "short names for pins in graph tests"
)]

use craft_api::diag::{Diagnostic, Severity};
use craft_kernel::{Job, run_at};

use super::{ArcKind, Graph, NONE};
use crate::codes::{FLOATING_NET, LOOP_BROKEN};
use crate::delay::PackedLib;
use crate::source::netlist::NetlistSource;
use crate::source::{GraphInput, Names, PinKind, SrcPin, TimingSource};
use crate::testdb::{Fixture, LINE, Toy, leaf, packed};

fn build_toy(toy: &Toy) -> (Graph, Vec<Diagnostic>) {
    Graph::build(&toy.input, &PackedLib::default(), &Job::new(None), toy).unwrap()
}

/// The level of every vertex, from `level_start`.
fn levels(g: &Graph) -> Vec<usize> {
    let mut out = vec![0; g.vertices()];
    for l in 0..g.levels() {
        for v in g.level_range(l) {
            out[v as usize] = l;
        }
    }
    out
}

/// The level of the pin with this name.
fn level_of(g: &Graph, lv: &[usize], names: &dyn Names, name: &str) -> usize {
    let pin = g
        .vertex_src
        .iter()
        .copied()
        .find(|&p| names.pin(p) == name)
        .unwrap_or_else(|| panic!("no pin {name}"));
    lv[g.vertex(pin).unwrap() as usize]
}

/// An input port, `n` inverters in a chain and an output port. Pins are numbered in that order.
fn chain(n: usize) -> Toy {
    let mut t = Toy::default();
    let inp = t.in_port("in");
    let mut prev = inp;
    let mut ends = Vec::new();
    for i in 0..n {
        let (a, y) = t.inv(&format!("i{i}"));
        ends.push((prev, a));
        prev = y;
    }
    let out = t.out_port("out");
    for (i, (d, s)) in ends.into_iter().enumerate() {
        t.add_net(&format!("n{i}"), Some(d), &[s]);
    }
    t.add_net("nout", Some(prev), &[out]);
    t
}

#[test]
fn chain_levels_are_contiguous() {
    let t = chain(5);
    let (g, diags) = build_toy(&t);
    assert!(diags.is_empty(), "{diags:?}");
    // in, then A and Y of each inverter, then out: 12 pins on 12 levels, one on each.
    assert_eq!(g.level_start, (0..=12).collect::<Vec<u32>>());
    assert_eq!(g.vertex_src, (0..12).map(SrcPin).collect::<Vec<_>>());
    // Every counting arc goes up exactly one level here.
    let lv = levels(&g);
    for a in 0..g.arcs.len() {
        assert_eq!(
            lv[g.arcs.to[a] as usize],
            lv[g.arcs.from[a] as usize] + 1,
            "arc {a}"
        );
    }
    assert_eq!(g.arcs.len(), 11);
}

#[test]
fn vertex_order_is_level_then_source_id() {
    // Pins are numbered from the end of the path: out 0, A 1, Y 2, in 3, and a lone port 4.
    let mut t = Toy::default();
    let out = t.out_port("out");
    let (a, y) = t.inv("i");
    let inp = t.in_port("in");
    let lone = t.in_port("lone");
    t.add_net("n0", Some(inp), &[a]);
    t.add_net("n1", Some(y), &[out]);
    let (g, _) = build_toy(&t);
    assert_eq!(g.level_start, [0, 2, 3, 4, 5]);
    assert_eq!(g.vertex_src, [inp, lone, a, y, out]);
    assert_eq!(g.vertex(out), Some(4));
    assert_eq!(g.vertex(inp), Some(0));
    assert_eq!(g.vertex(SrcPin(99)), None);
    assert_eq!(g.src_vertex, [4, 2, 3, 0, 1]);
}

#[test]
fn fanin_sorted_by_arc_then_pin() {
    // A cell whose arcs are listed from pin 1 first: arc 0 is B to Y, arc 1 is A to Y.
    let mut t = Toy::default();
    let c = t.cell(vec![(1, 2, LINE), (0, 2, LINE)]);
    let a = t.add_pin("g/A", PinKind::CellIn, Some((c, 0)));
    let b = t.add_pin("g/B", PinKind::CellIn, Some((c, 1)));
    let y = t.add_pin("g/Y", PinKind::CellOut, Some((c, 2)));
    let (ia, _) = t.inv("i");
    let inp = t.in_port("in");
    t.add_net("na", Some(inp), &[a, ia]);
    t.add_net("nb", None, &[b]);
    let (g, _) = build_toy(&t);
    let vy = g.vertex(y).unwrap() as usize;
    let fanin: Vec<u32> = g.fanin.row(vy).iter().map(|a| a.0).collect();
    assert_eq!(fanin, [0, 1]);
    // Arc 0 starts at B, which has the higher pin number.
    let from: Vec<SrcPin> = fanin
        .iter()
        .map(|&a| g.vertex_src[g.arcs.from[a as usize] as usize])
        .collect();
    assert_eq!(from, [b, a]);
    // The fan-out of the net driver is in arc order too, and no list is out of order.
    for v in 0..g.vertices() {
        for row in [g.fanin.row(v), g.fanout.row(v)] {
            assert!(row.windows(2).all(|w| w[0] < w[1]), "vertex {v}: {row:?}");
        }
    }
    // The port drives two sinks, by arcs 3 and 4 in the order the net lists them.
    let vin = g.vertex(inp).unwrap() as usize;
    let out: Vec<u32> = g.fanout.row(vin).iter().map(|a| a.0).collect();
    assert_eq!(out, [3, 4]);
}

/// A ring of three inverters. `y_first` numbers the output pin of each inverter before its
/// input pin.
fn ring(y_first: bool) -> Toy {
    let mut t = Toy::default();
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    for i in 0..3 {
        let c = t.cell(vec![(0, 1, LINE)]);
        let (a, y) = if y_first {
            let y = t.add_pin(&format!("i{i}/Y"), PinKind::CellOut, Some((c, 1)));
            (
                t.add_pin(&format!("i{i}/A"), PinKind::CellIn, Some((c, 0))),
                y,
            )
        } else {
            let a = t.add_pin(&format!("i{i}/A"), PinKind::CellIn, Some((c, 0)));
            (
                a,
                t.add_pin(&format!("i{i}/Y"), PinKind::CellOut, Some((c, 1))),
            )
        };
        ins.push(a);
        outs.push(y);
    }
    for i in 0..3 {
        t.add_net(&format!("n{i}"), Some(outs[i]), &[ins[(i + 1) % 3]]);
    }
    t
}

fn loop_warnings(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
    diags.iter().filter(|d| d.code() == LOOP_BROKEN).collect()
}

#[test]
fn loop_broken_at_lowest_arc_tim0103() {
    let t = ring(false);
    let (g, diags) = build_toy(&t);
    let w = loop_warnings(&diags);
    assert_eq!(w.len(), 1, "{diags:?}");
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "combinational loop through 6 pins: i0/A -> i0/Y -> i1/A -> i1/Y -> i2/A -> i2/Y \
         -> i0/A; broken at the arc from `i0/A` to `i0/Y`"
    );
    // Exactly one arc is disabled: the cell arc of i0, which is arc 0.
    let off: Vec<usize> = (0..g.arcs.len()).filter(|&a| g.arcs.disabled[a]).collect();
    assert_eq!(off, [0]);
    // With it gone the pins are on six levels, starting after the broken arc.
    assert_eq!(g.level_start, (0..=6).collect::<Vec<u32>>());
    assert_eq!(g.vertex_src[0], SrcPin(1));
}

#[test]
fn loop_break_uses_the_lowest_start_pin_before_the_arc_id() {
    // Pin 0 is `i0/Y`, so the arc to break starts there. It is a net arc, whose ID is higher
    // than that of every cell arc.
    let t = ring(true);
    let (g, diags) = build_toy(&t);
    let w = loop_warnings(&diags);
    assert_eq!(w.len(), 1, "{diags:?}");
    assert!(
        w[0].message
            .ends_with("broken at the arc from `i0/Y` to `i1/A`"),
        "{}",
        w[0].message
    );
    let off: Vec<usize> = (0..g.arcs.len()).filter(|&a| g.arcs.disabled[a]).collect();
    assert_eq!(off.len(), 1);
    assert!(matches!(g.arcs.kind[off[0]], ArcKind::Net(_)));
}

#[test]
fn self_loop_reported() {
    let mut t = Toy::default();
    let c = t.cell(vec![(0, 0, LINE)]);
    let a = t.add_pin("u/A", PinKind::CellIn, Some((c, 0)));
    t.add_net("n", None, &[a]);
    let (g, diags) = build_toy(&t);
    let w = loop_warnings(&diags);
    assert_eq!(w.len(), 1, "{diags:?}");
    assert_eq!(
        w[0].message,
        "combinational loop through 1 pin: u/A -> u/A; broken at the arc from `u/A` to `u/A`"
    );
    assert!(g.arcs.disabled[0]);
    assert_eq!(g.level_start, [0, 1]);
}

#[test]
fn two_loops_through_one_pin_are_both_broken() {
    // Pins 0 and 1 of one cell feed each other, and pin 1 also feeds pin 2, which feeds pin 1:
    // one component, two cycles. Breaking one arc leaves the other, found in the next pass.
    let mut t = Toy::default();
    let c = t.cell(vec![(0, 1, LINE), (1, 0, LINE), (1, 2, LINE), (2, 1, LINE)]);
    for k in 0..3 {
        t.add_pin(&format!("p{k}"), PinKind::CellIn, Some((c, k)));
    }
    let (g, diags) = build_toy(&t);
    let w = loop_warnings(&diags);
    // The first break is arc 0, the lowest arc out of pin 0. Then `p1` and `p2` still feed each
    // other, and the lowest arc out of the lowest pin of that loop is arc 2.
    let msgs: Vec<&str> = w.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        msgs,
        [
            "combinational loop through 2 pins: p0 -> p1 -> p0; broken at the arc from `p0` to `p1`",
            "combinational loop through 2 pins: p1 -> p2 -> p1; broken at the arc from `p1` to `p2`",
        ]
    );
    let off: Vec<usize> = (0..4).filter(|&a| g.arcs.disabled[a]).collect();
    assert_eq!(off, [0, 2]);
    assert_eq!(g.vertices(), 3);
}

#[test]
fn flop_cuts_clock_to_q() {
    // The port `clk` goes through two buffers to the flop `f`, whose Q goes through an
    // inverter back to its own D.
    let mut fx = Fixture::new();
    let (dff, inv, buf) = (fx.cell("DFF"), fx.cell("INV"), fx.cell("BUF"));
    let top = fx.top;
    fx.edit(|t| {
        let [clk, c1, c2, q, nq] = ["clk", "c1", "c2", "q", "nq"]
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap());
        let p = t
            .add_port(top, "clk", None, craft_db::PortDir::Input)
            .unwrap();
        t.connect_port(p, Some(clk)).unwrap();
        leaf(t, top, "b1", buf, &[("A", clk), ("Y", c1)]);
        leaf(t, top, "b2", buf, &[("A", c1), ("Y", c2)]);
        leaf(t, top, "f", dff, &[("D", nq), ("CK", c2), ("Q", q)]);
        leaf(t, top, "i", inv, &[("A", q), ("Y", nq)]);
    });
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, diags) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    assert!(diags.iter().all(|d| d.code() != LOOP_BROKEN), "{diags:?}");
    let lv = levels(&g);
    let at = |name: &str| level_of(&g, &lv, src.names(), name);
    // The clock path: port, then a net, a buffer, a net, a buffer and a net.
    assert_eq!(at("clk"), 0);
    assert_eq!(at("b2/Y"), 4);
    assert_eq!(at("f/CK"), 5);
    // Q starts a path: level 0, although CK is five levels up.
    assert_eq!(at("f/Q"), 0);
    assert_eq!(at("i/A"), 1);
    assert_eq!(at("i/Y"), 2);
    // The checks from CK to D are not counted: D follows the inverter, not the clock.
    assert_eq!(at("f/D"), 3);
    let cuts: Vec<usize> = (0..g.arcs.len()).filter(|&a| g.arcs.cut[a]).collect();
    assert_eq!(cuts.len(), 1);
    let checks = g
        .arcs
        .kind
        .iter()
        .filter(|k| matches!(k, ArcKind::Check(_)))
        .count();
    assert_eq!(checks, 2);
    assert!(g.arcs.disabled.iter().all(|&d| !d));
}

#[test]
fn latch_data_to_output_is_cut_too() {
    let mut fx = Fixture::new();
    let (lat, inv) = (fx.cell("LAT"), fx.cell("INV"));
    let top = fx.top;
    fx.edit(|t| {
        let g = t.add_net(craft_db::ROOT_SCOPE, "g", top).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", top).unwrap();
        let nq = t.add_net(craft_db::ROOT_SCOPE, "nq", top).unwrap();
        leaf(t, top, "l", lat, &[("D", nq), ("G", g), ("Q", q)]);
        leaf(t, top, "i", inv, &[("A", q), ("Y", nq)]);
    });
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, diags) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    // D to Q and G to Q are both cut, so the feedback through the inverter is no loop.
    assert!(diags.iter().all(|d| d.code() != LOOP_BROKEN), "{diags:?}");
    let name = |v: u32| src.names().pin(g.vertex_src[v as usize]);
    let mut cut: Vec<(String, String)> = (0..g.arcs.len())
        .filter(|&a| g.arcs.cut[a])
        .map(|a| (name(g.arcs.from[a]), name(g.arcs.to[a])))
        .collect();
    cut.sort();
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(cut, [pair("l/D", "l/Q"), pair("l/G", "l/Q")]);
}

#[test]
fn floating_net_note_tim0105() {
    let mut t = Toy::default();
    let (a, y) = t.inv("i");
    let out = t.out_port("out");
    t.add_net("loose", None, &[a]);
    t.add_net("n", Some(y), &[out]);
    t.add_net("empty", None, &[]);
    let (g, diags) = build_toy(&t);
    let notes: Vec<_> = diags.iter().filter(|d| d.code() == FLOATING_NET).collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(
        notes[0].message,
        "1 nets have sinks and no driver, for example `loose`; their sinks are unconstrained \
         startpoints"
    );
    // The sink is a startpoint at level 0.
    assert_eq!(g.nets.driver[0], NONE);
    assert_eq!(levels(&g)[g.vertex(a).unwrap() as usize], 0);
}

#[test]
fn tied_net_without_driver_has_no_tim0105() {
    let mut t = Toy::default();
    let (a, _) = t.inv("tied");
    let (b, _) = t.inv("loose");
    t.add_net("zero", None, &[a]);
    t.input.nets[0].constant = Some(false);
    t.add_net("floating", None, &[b]);
    let (_, diags) = build_toy(&t);
    let notes: Vec<_> = diags.iter().filter(|d| d.code() == FLOATING_NET).collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert!(
        notes[0]
            .message
            .starts_with("1 nets have sinks and no driver, for example `floating`;"),
        "{}",
        notes[0].message
    );
}

#[test]
fn net_table_has_sinks_in_vertex_order() {
    let mut t = Toy::default();
    // Pin `x` (number 1) is reached by the net and by a cell arc behind an inverter, so it is
    // on a higher level than the port `y` (number 2), which only the net reaches. The sinks are
    // in ascending pin number, x then y; the table has them by vertex, y then x.
    let c = t.cell(vec![(0, 1, LINE)]);
    let p0 = t.add_pin("c/P", PinKind::CellIn, Some((c, 0)));
    let x = t.add_pin("c/X", PinKind::CellIn, Some((c, 1)));
    let y = t.out_port("y");
    let inp = t.in_port("in");
    let (a, iy) = t.inv("i");
    t.add_net("n", Some(inp), &[x, y, a]);
    t.add_net("m", Some(iy), &[p0]);
    let (g, _) = build_toy(&t);
    let (vx, vy) = (g.vertex(x).unwrap(), g.vertex(y).unwrap());
    assert!(vy < vx);
    assert_eq!(g.nets.sinks.row(0), [vy, g.vertex(a).unwrap(), vx]);
    assert_eq!(g.nets.driver[0], g.vertex(inp).unwrap());
    assert_eq!(g.nets.name_id, [0, 1]);
}

#[test]
fn input_that_breaks_its_contract_is_tim0001() {
    let mut t = Toy::default();
    let (a, _) = t.inv("i");
    t.add_net("n", Some(a), &[SrcPin(77)]);
    let e = Graph::build(&t.input, &PackedLib::default(), &Job::new(None), &t).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert!(e.message.contains("77"), "{}", e.message);

    let mut t = Toy::default();
    t.in_port("a");
    t.in_port("b");
    t.input.pins.swap(0, 1);
    let e = Graph::build(&t.input, &PackedLib::default(), &Job::new(None), &t).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert!(e.message.contains("ascending"), "{}", e.message);
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A random DAG of about 50 000 pins: 2000 input ports and 16 000 two-input gates, each input
/// pin driven by an earlier output or a port.
fn random_dag(seed: u64) -> Toy {
    let mut s = seed;
    let mut t = Toy::default();
    let mut drivers: Vec<SrcPin> = (0..2000).map(|i| t.in_port(&format!("in{i}"))).collect();
    let mut sinks: Vec<Vec<SrcPin>> = vec![Vec::new(); drivers.len()];
    for g in 0..16_000 {
        let c = t.cell(vec![(0, 2, LINE), (1, 2, LINE)]);
        let a = t.add_pin(&format!("g{g}/A"), PinKind::CellIn, Some((c, 0)));
        let b = t.add_pin(&format!("g{g}/B"), PinKind::CellIn, Some((c, 1)));
        let y = t.add_pin(&format!("g{g}/Y"), PinKind::CellOut, Some((c, 2)));
        for pin in [a, b] {
            // Prefer recent drivers so that the graph is deep.
            let n = drivers.len() as u64;
            let back = splitmix(&mut s) % n.min(64) + 1;
            let d = usize::try_from(n - back).unwrap();
            sinks[d].push(pin);
        }
        drivers.push(y);
        sinks.push(Vec::new());
    }
    for (i, (d, ss)) in drivers.iter().zip(&sinks).enumerate() {
        t.add_net(&format!("n{i}"), Some(*d), ss);
    }
    t
}

#[test]
fn build_is_deterministic() {
    let t = random_dag(0x5EED_2026);
    assert!(t.input.pins.len() >= 50_000, "{}", t.input.pins.len());
    let build = || {
        let job = Job::new(None);
        let (graph, notes) = Graph::build(&t.input, &PackedLib::default(), &job, &t).unwrap();
        (graph, notes, job.progress().done)
    };
    let (base, base_diags, base_work) = run_at(1, build).unwrap();
    // 50,000 pins charged three times; 32,000 cell arcs; 18,000 nets;
    // one SCC pass over 50,000 vertices and 64,000 arcs.
    assert_eq!(base_work, 314_000);
    assert!(base.levels() > 50, "only {} levels", base.levels());
    for threads in [8, 16] {
        let (g, diags, work) = run_at(threads, build).unwrap();
        assert!(g == base, "graph differs at {threads} threads");
        assert_eq!(diags, base_diags);
        assert_eq!(work, base_work);
    }
    // The levels are a valid order: every counting arc goes up.
    let lv = levels(&base);
    for a in 0..base.arcs.len() {
        assert!(
            lv[base.arcs.to[a] as usize] > lv[base.arcs.from[a] as usize],
            "arc {a}"
        );
    }
    // Inside a level the vertices are in source order.
    for l in 0..base.levels() {
        let r = base.level_range(l);
        let ids: Vec<SrcPin> = r.map(|v| base.vertex_src[v as usize]).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "level {l}");
    }
}

#[test]
fn cancelled_job_stops_the_build() {
    let t = chain(3);
    let job = Job::new(None);
    job.cancel();
    let e = Graph::build(&t.input, &PackedLib::default(), &job, &t).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003");
}

fn cancel_in_loop(stage: &'static str) {
    use crate::build::tests::{stopped, trace};
    let t = ring(false);
    let job = Job::default();
    let _trace = trace(stage, 3, &job);
    let e = Graph::build(&t.input, &PackedLib::default(), &job, &t)
        .err()
        .unwrap();
    stopped(&e, stage, 3);
}

#[test]
fn cancellation_stops_inside_scc() {
    cancel_in_loop("graph.scc.step");
}

#[test]
fn cancellation_stops_inside_loop_bfs() {
    cancel_in_loop("graph.bfs.arc");
}

#[test]
fn cancellation_stops_at_the_wave_of_a_broad_level() {
    use crate::build::tests::{stopped, trace};
    let mut t = Toy::default();
    let input = t.in_port("in");
    let sinks: Vec<_> = (0..64).map(|i| t.out_port(&format!("o{i}"))).collect();
    t.add_net("n", Some(input), &sinks);
    let job = Job::default();
    // The wave of the source vertex, then the wave of the 64 sinks.
    let _trace = trace("graph.level.wave", 2, &job);
    let e = Graph::build(&t.input, &PackedLib::default(), &job, &t)
        .err()
        .unwrap();
    stopped(&e, "graph.level.wave", 2);
    // Pin scan, zero cell arcs, one net, one round of the loop search. The waves are charged
    // only after the levels are final, so a stop before that charges none.
    assert_eq!(job.progress().done, 65 + 1 + 65 + 64);
}

#[test]
fn post_sort_and_csr_checks_stop_before_the_next_phase() {
    use crate::build::tests::{stopped, trace};
    let t = chain(4);
    for stage in [
        "graph.cell_csr.after",
        "graph.cell_sort.after",
        "graph.counting.csr.after",
        "graph.order.after",
        "graph.end_csr.after",
        "graph.sink_sort.after",
    ] {
        let job = Job::default();
        let _trace = trace(stage, 1, &job);
        let e = Graph::build(&t.input, &PackedLib::default(), &job, &t)
            .err()
            .unwrap();
        stopped(&e, stage, 1);
    }
}

#[test]
fn empty_input_has_no_levels() {
    let (g, diags) = Graph::build(
        &GraphInput::default(),
        &PackedLib::default(),
        &Job::new(None),
        &Toy::default(),
    )
    .unwrap();
    assert_eq!(diags, []);
    assert_eq!((g.vertices(), g.levels()), (0, 0));
}

/// A pad: the port `io` and the bidirectional pin of the pad cell are on one net. The cell
/// drives the pin (`out_i` to `pin`) and reads it (`pin` to `in_o`), and the chip logic reads
/// `in_o` and drives `out_i` through an inverter: a loop with one vertex for the pin.
fn pad() -> (Toy, [SrcPin; 3]) {
    use crate::source::PinKind;
    let mut t = Toy::default();
    let io = t.add_pin("io", PinKind::InOutPort, None);
    let c = t.cell(vec![
        (0, 1, crate::testdb::LINE),
        (1, 2, crate::testdb::LINE),
    ]);
    let out_i = t.add_pin("pad/out_i", PinKind::CellIn, Some((c, 0)));
    let pin = t.add_pin("pad/inout_io", PinKind::CellInOut, Some((c, 1)));
    let in_o = t.add_pin("pad/in_o", PinKind::CellOut, Some((c, 2)));
    let (a, y) = t.inv("u_inv");
    t.add_net("pad_net", Some(io), &[pin]);
    t.add_net("in_net", Some(in_o), &[a]);
    t.add_net("out_net", Some(y), &[out_i]);
    (t, [io, pin, out_i])
}

fn build_pad(bidirect_inst_paths: bool) -> (Toy, [SrcPin; 3], Graph, Vec<Diagnostic>) {
    let (t, pins) = pad();
    let (g, d) = Graph::build_with(
        &t.input,
        &PackedLib::default(),
        &Job::new(None),
        &t,
        0.0,
        false,
        bidirect_inst_paths,
    )
    .unwrap();
    (t, pins, g, d)
}

#[test]
fn a_pad_pin_is_one_vertex_when_the_paths_into_the_cell_are_on_and_its_loop_is_broken() {
    let (_, _, g, d) = build_pad(true);
    assert!(g.loops);
    assert_eq!(g.shadows.len(), 0);
    let codes: Vec<&str> = d.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["TIM0103"], "{d:?}");
}

#[test]
fn a_pad_pin_is_a_driver_and_a_receiver_apart_and_has_no_loop() {
    let (t, [io, pin, out_i], g, d) = build_pad(false);
    assert!(!g.loops);
    let codes: Vec<&str> = d.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["TIM0114"], "{d:?}");
    assert!(
        d[0].message.contains("1 bidirectional pins of pads")
            && d[0].message.contains("pad/inout_io"),
        "{}",
        d[0].message
    );
    // The port and the pin split: the port ends the paths that drive it in a vertex of its own,
    // and the vertex of the pin is the one the paths from the port go through.
    assert_eq!(g.shadows.len(), 2);
    let (v_io, v_pin) = (g.vertex(io).unwrap(), g.vertex(pin).unwrap());
    let end = g.end_vertex(io).unwrap();
    assert_ne!(end, v_io);
    // The names are those of the pins that were split.
    assert_eq!(g.vertex_src[end as usize], io);
    let drive = g.shadows.iter().find(|s| !s.end).map(|s| s.vertex).unwrap();
    assert_eq!(g.vertex_src[drive as usize], pin);
    assert_ne!(drive, v_pin);
    let from_to = |v: u32, fan_in: bool| -> Vec<(u32, u32)> {
        let row = if fan_in {
            g.fanin.row(v as usize)
        } else {
            g.fanout.row(v as usize)
        };
        row.iter()
            .map(|a| (g.arcs.from[a.0 as usize], g.arcs.to[a.0 as usize]))
            .collect()
    };
    // The pin takes the paths of the port, and goes on into the cell, through `in_o`.
    let in_o = u32::try_from(
        g.vertex_src
            .iter()
            .position(|&s| crate::source::Names::pin(&t, s) == "pad/in_o")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(from_to(v_pin, true), [(v_io, v_pin)]);
    assert_eq!(from_to(v_pin, false), [(v_pin, in_o)]);
    // The cell drives the driver side of the pin, which drives the end of the port.
    let v_out = g.vertex(out_i).unwrap();
    assert_eq!(from_to(drive, true), [(v_out, drive)]);
    assert_eq!(from_to(drive, false), [(drive, end)]);
    assert_eq!(from_to(end, false).len(), 0);
    assert_eq!(from_to(v_io, true).len(), 0);
}

/// Two pads and the port on one net (as `IOA2` and `IOA3` share a net in a design): each pad
/// drives the receiver of the other and the end of the port, and never its own receiver.
#[test]
fn two_pads_on_one_net_drive_each_other_and_the_port_but_not_themselves() {
    use crate::source::PinKind;
    let mut t = Toy::default();
    let io = t.add_pin("io", PinKind::InOutPort, None);
    let mut pad = |name: &str| {
        let c = t.cell(vec![
            (0, 1, crate::testdb::LINE),
            (1, 2, crate::testdb::LINE),
        ]);
        let out_i = t.add_pin(&format!("{name}/out_i"), PinKind::CellIn, Some((c, 0)));
        let pin = t.add_pin(
            &format!("{name}/inout_io"),
            PinKind::CellInOut,
            Some((c, 1)),
        );
        let in_o = t.add_pin(&format!("{name}/in_o"), PinKind::CellOut, Some((c, 2)));
        (out_i, pin, in_o)
    };
    let (out1, pin1, in1) = pad("pad1");
    let (out2, pin2, in2) = pad("pad2");
    t.add_net("pad_net", Some(io), &[pin1, pin2]);
    let (g, d) = Graph::build_with(
        &t.input,
        &PackedLib::default(),
        &Job::new(None),
        &t,
        0.0,
        false,
        false,
    )
    .unwrap();
    assert!(!g.loops, "{d:?}");
    // The end of the port and one driver side for each pad.
    assert_eq!(g.shadows.len(), 3);
    let end = g.end_vertex(io).unwrap();
    let drive = |pin: SrcPin| g.shadows_of(pin).next().unwrap();
    let (drive1, drive2) = (drive(pin1), drive(pin2));
    let (v_pin1, v_pin2) = (g.vertex(pin1).unwrap(), g.vertex(pin2).unwrap());
    let to = |v: u32| -> Vec<u32> {
        g.fanout
            .row(v as usize)
            .iter()
            .map(|a| g.arcs.to[a.0 as usize])
            .collect()
    };
    // The driver of a pad drives the receiver of the other pad and the end of the port: the
    // path `out_i` of pad 1 to the pin of pad 2 and on to its `in_o` exists, and the one to the
    // pin of its own receiver does not.
    let mut want1 = vec![v_pin2, end];
    want1.sort_unstable();
    let mut want2 = vec![v_pin1, end];
    want2.sort_unstable();
    let sorted = |mut v: Vec<u32>| {
        v.sort_unstable();
        v
    };
    assert_eq!(sorted(to(drive1)), want1);
    assert_eq!(sorted(to(drive2)), want2);
    assert!(!to(drive1).contains(&v_pin1) && !to(drive2).contains(&v_pin2));
    assert!(to(v_pin2).contains(&g.vertex(in2).unwrap()));
    assert!(to(v_pin1).contains(&g.vertex(in1).unwrap()));
    // The cell arcs of each pad end at its driver side.
    assert_eq!(g.fanin.row(drive1 as usize).len(), 1);
    assert_eq!(
        g.arcs.from[g.fanin.row(drive2 as usize)[0].0 as usize],
        g.vertex(out2).unwrap()
    );
    assert_eq!(
        g.arcs.from[g.fanin.row(drive1 as usize)[0].0 as usize],
        g.vertex(out1).unwrap()
    );
    // Each pad has one added net, and each of its sinks is on it once: the loads are counted
    // once for each driver.
    for (pin, drv) in [(pin1, drive1), (pin2, drive2)] {
        let nets: Vec<u32> = g
            .pad_nets
            .iter()
            .filter(|&&(_, added)| g.nets.driver[added as usize] == drv)
            .map(|&(_, added)| added)
            .collect();
        assert_eq!(nets.len(), 1, "{pin:?}");
        let sinks = g.nets.sinks.row(nets[0] as usize);
        let mut dedup = sinks.to_vec();
        dedup.dedup();
        assert_eq!(dedup, sinks);
        assert_eq!(sinks.len(), 2);
    }
    // The pad net is one net of the source with two added nets.
    assert_eq!(g.split_nets_of(0).count(), 2);
}

/// The net of the pad has a cell output on it as well, an analog pin: it drives the net, the
/// port and the pad pin are sinks, and the loop through the pad is still there with one vertex
/// for the pin. The driver side of the pin drives the port, which ends the paths.
#[test]
fn a_pad_net_that_a_cell_output_drives_splits_the_pin_and_keeps_the_port_as_it_is() {
    use crate::source::PinKind;
    let mut t = Toy::default();
    let io = t.add_pin("io", PinKind::InOutPort, None);
    let (_, analog) = t.inv("u_analog");
    let c = t.cell(vec![
        (0, 1, crate::testdb::LINE),
        (1, 2, crate::testdb::LINE),
    ]);
    let out_i = t.add_pin("pad/out_i", PinKind::CellIn, Some((c, 0)));
    let pin = t.add_pin("pad/inout_io", PinKind::CellInOut, Some((c, 1)));
    let in_o = t.add_pin("pad/in_o", PinKind::CellOut, Some((c, 2)));
    let (a, y) = t.inv("u_inv");
    t.add_net("pad_net", Some(analog), &[io, pin]);
    t.add_net("in_net", Some(in_o), &[a]);
    t.add_net("out_net", Some(y), &[out_i]);
    let build = |bidirect| {
        Graph::build_with(
            &t.input,
            &PackedLib::default(),
            &Job::new(None),
            &t,
            0.0,
            false,
            bidirect,
        )
        .unwrap()
    };
    let (g, d) = build(true);
    assert!(g.loops, "{d:?}");
    let (g, d) = build(false);
    assert!(!g.loops, "{d:?}");
    // The port is no start here and gets no end vertex of its own: it is a sink.
    assert_eq!(g.end_vertex(io), None);
    assert_eq!(g.shadows.len(), 1);
    let drive = g.shadows[0].vertex;
    let v_io = g.vertex(io).unwrap();
    let to: Vec<u32> = g
        .fanout
        .row(drive as usize)
        .iter()
        .map(|a| g.arcs.to[a.0 as usize])
        .collect();
    assert_eq!(to, [v_io]);
    assert_eq!(g.fanout.row(v_io as usize).len(), 0);
    let _ = pin;
}

/// Rows that move to a lower place leave the replacements of the rows they pass behind: the
/// moved rows read their own items.
#[test]
fn shifting_the_tail_of_rows_down_drops_the_replacements_it_passes() {
    use super::Rows;
    use craft_db::Csr;
    // Five rows, the tail is row 4; row 3 is replaced and no row from 4 on.
    let mut r = Rows::new(Csr {
        offsets: vec![0, 1, 2, 3, 4, 5],
        items: vec![10_u32, 11, 12, 13, 14],
    });
    r.set(3, vec![99]);
    // The tail starts at 3 now: row 3 and its replacement go.
    r.shift_tail(4, 3);
    assert_eq!(r.row(2), [12]);
    assert_eq!(r.row(3), [14]);
    // The tail moves up again: an empty row in between.
    r.shift_tail(3, 4);
    assert_eq!(r.row(3), Vec::<u32>::new());
    assert_eq!(r.row(4), [14]);
}
