//! The counts of registers and clock cells on the clock network: a flop on the clock port, behind a
//! buffer, behind a clock gate and behind an inverter, the clock gate and the buffer and inverter
//! themselves, and the class and the code of every part that is not counted, each against a hand
//! count of the cycles.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use craft_db::library::{FnVar, Function, InternalPowerArc, Library};
use sc_power::counted::{InstCounts, Item, PartKind, SPLIT};
use sc_replay::Netlist;

use crate::common::{at, design_on, diags, edited_lib, message, run_with, vcd};

fn pin(m: &craft_db::library::Master, name: &str) -> u16 {
    u16::try_from(m.pins.iter().position(|p| p.name == name).unwrap()).unwrap()
}

fn one() -> craft_db::library::Table {
    craft_db::library::Table {
        var_1: None,
        index_1: vec![],
        var_2: None,
        index_2: vec![],
        values: vec![1.0],
    }
}

/// A group with no condition.
fn group(related: &[u16]) -> InternalPowerArc {
    InternalPowerArc {
        related: related.to_vec(),
        when: None,
        pg_pin: None,
        rise: Some(one()),
        fall: Some(one()),
    }
}

fn master<'a>(lib: &'a mut Library, cell: &str) -> &'a mut craft_db::library::Master {
    lib.masters.iter_mut().find(|m| m.name == cell).unwrap()
}

/// The library with one group on the clock pin and one on the output of each cell of the test.
fn lib() -> craft_db::LibSet {
    edited_lib(|l| {
        for (cell, input, output) in [
            ("sky130_fd_sc_hd__dfxtp_1", "CLK", "Q"),
            ("sky130_fd_sc_hd__dlclkp_1", "CLK", "GCLK"),
            ("sky130_fd_sc_hd__buf_1", "A", "X"),
            ("sky130_fd_sc_hd__inv_1", "A", "Y"),
        ] {
            let m = master(l, cell);
            m.leakage_states.clear();
            for p in &mut m.pins {
                p.internal.clear();
            }
            let (i, o) = (pin(m, input), pin(m, output));
            m.pins[usize::from(i)].internal = vec![group(&[])];
            m.pins[usize::from(o)].internal = vec![group(&[i])];
        }
    })
}

const NETLIST: &str = "module top(input clk, input en, input d, output qa, output qb, output qc, \
    output qe, output qu);\nwire cb, cg, ci;\n\
    sky130_fd_sc_hd__buf_1 bc (.A(clk), .X(cb));\n\
    sky130_fd_sc_hd__dlclkp_1 g (.CLK(clk), .GATE(en), .GCLK(cg));\n\
    sky130_fd_sc_hd__inv_1 ic (.A(clk), .Y(ci));\n\
    sky130_fd_sc_hd__dfxtp_1 a_reg (.CLK(clk), .D(d), .Q(qa));\n\
    sky130_fd_sc_hd__dfxtp_1 b_reg (.CLK(cb), .D(d), .Q(qb));\n\
    sky130_fd_sc_hd__dfxtp_1 c_reg (.CLK(cg), .D(d), .Q(qc));\n\
    sky130_fd_sc_hd__dfxtp_1 e_reg (.CLK(ci), .D(d), .Q(qe));\n\
    sky130_fd_sc_hd__dfxtp_1 u_reg (.CLK(clk), .D(d), .Q(qu));\nendmodule\n";

const EN: [u8; 8] = [1, 0, 1, 1, 0, 0, 1, 0];
const A: [u8; 8] = [0, 1, 0, 0, 1, 1, 0, 1];
const B: [u8; 8] = [1, 1, 0, 1, 0, 0, 1, 1];
const C: [u8; 8] = [0, 1, 1, 0, 0, 1, 0, 0];
const E: [u8; 8] = [0, 0, 1, 1, 0, 1, 1, 0];

fn counts_of(
    r: &sc_replay::Replay,
    nl: &Netlist<'_>,
    inst: &str,
) -> Vec<(PartKind, Vec<(Item, u64)>)> {
    let w = r.cell_words(nl).unwrap();
    let j = w
        .inst
        .iter()
        .position(|&k| nl.inst_name(k as usize) == inst)
        .unwrap_or_else(|| panic!("no counts for {inst}"));
    let lo = if j == 0 { 0 } else { w.ends[j - 1] as usize };
    let ic = InstCounts::of(&w.words[lo..w.ends[j] as usize]).unwrap();
    let lc = nl.insts[w.inst[j] as usize].lc.index();
    let parts = &r.plan.cell_parts[lc];
    assert_eq!(ic.key, parts.key(&nl.master(w.inst[j] as usize).name));
    parts
        .split(ic.mask, ic.counts)
        .unwrap()
        .into_iter()
        .map(|(k, v)| {
            (
                parts.parts[k].kind,
                parts.parts[k]
                    .items
                    .iter()
                    .copied()
                    .zip(v.iter().copied())
                    .collect(),
            )
        })
        .collect()
}

fn get(c: &[(PartKind, Vec<(Item, u64)>)], pin: u16, item: Item) -> u64 {
    c.iter()
        .filter(|(k, _)| matches!(k, PartKind::Pin(p) | PartKind::Pulse(p) if *p == pin))
        .flat_map(|(_, v)| v.iter())
        .find(|(i, _)| *i == item)
        .unwrap_or_else(|| panic!("no {item:?} for pin {pin}"))
        .1
}

fn ev(group: u16, related: Option<u16>, rise: bool) -> Item {
    Item::Event {
        group,
        related,
        rise,
    }
}

/// The cycles each of a register's changes falls in, against the pulses of its clock `p`: the
/// rises and the falls that the clock caused, all changes, and the changes with no pulse.
fn flop(r: &[u8], p: &[bool]) -> (u64, u64, u64, u64) {
    let t = 1..r.len();
    let rise = t
        .clone()
        .filter(|&t| p[t] && r[t] == 1 && r[t - 1] == 0)
        .count() as u64;
    let fall = t
        .clone()
        .filter(|&t| p[t] && r[t] == 0 && r[t - 1] == 1)
        .count() as u64;
    let changes = t.clone().filter(|&t| r[t] != r[t - 1]).count() as u64;
    let unmatched = t.filter(|&t| r[t] != r[t - 1] && !p[t]).count() as u64;
    (rise, fall, changes, unmatched)
}

#[test]
fn registers_and_clock_cells_behind_buffers_and_clock_gates_are_counted_by_their_pulses() {
    let libs = lib();
    let snap = design_on(NETLIST, &libs);
    let m = libs.libs[0]
        .library
        .masters
        .iter()
        .find(|m| m.name == "sky130_fd_sc_hd__dlclkp_1")
        .unwrap();
    assert!(
        sc_power::counted::plain_rising_clock(m),
        "the library clock gate is a latch-based gate for rising-edge registers"
    );
    let text = vcd(&[
        ("en", &EN),
        ("d", &[0, 1, 1, 0, 0, 1, 1, 0]),
        ("a", &A),
        ("b", &B),
        ("c", &C),
        ("e", &E),
    ]);
    let nl = Netlist::new(&snap.design).unwrap();
    let mut seen = Vec::new();
    for (threads, words, chunk) in [(1, 1, 0), (8, 16, 0), (8, 1, 1)] {
        let r = at(threads, || {
            run_with(&snap, &text, |p| {
                p.words = Some(words);
                p.chunk_bits = chunk;
            })
            .unwrap()
        });
        let clk: Vec<bool> = (0..8).map(|t| t > 0).collect();
        // The gate pulses when the clock does and its enable was 1 at the sample before.
        let gated: Vec<bool> = (0..8).map(|t| t > 0 && EN[t - 1] == 1).collect();
        assert_eq!(gated.iter().filter(|&&b| b).count(), 4);
        // The nets that carry a pulse: the clock port, the buffer output and the gated clock.
        let net_of = |name: &str| {
            (0..nl.nets.len())
                .find(|&n| nl.net_name(n) == name)
                .unwrap()
        };
        for (name, carries) in [("clk", true), ("cb", true), ("cg", true), ("ci", false)] {
            assert_eq!(
                r.plan.pulse_slot[net_of(name)] != sc_replay::netlist::NONE,
                carries,
                "{name}"
            );
        }
        assert_eq!(r.plan.pulse_nets, 3);
        assert_eq!(r.plan.gates, 1);
        let m = |cell: &str, inst: &str| {
            let k = (0..nl.insts.len())
                .find(|&k| nl.inst_name(k) == inst)
                .unwrap();
            let master = nl.master(k);
            assert_eq!(master.name, cell);
            master
        };
        // A flop on the clock port: a rise and a fall of its clock pin in each of 7 cycles, and
        // its output as the register changes.
        let q = pin(m("sky130_fd_sc_hd__dfxtp_1", "a_reg"), "Q");
        let clk_pin = pin(m("sky130_fd_sc_hd__dfxtp_1", "a_reg"), "CLK");
        for (inst, series, p) in [("a_reg", A, &clk), ("b_reg", B, &clk), ("c_reg", C, &gated)] {
            let c = counts_of(&r, &nl, inst);
            let pulses = p.iter().filter(|&&b| b).count() as u64;
            assert_eq!(
                get(&c, clk_pin, ev(0, None, true)),
                pulses * SPLIT,
                "{inst}"
            );
            assert_eq!(
                get(&c, clk_pin, ev(0, None, false)),
                pulses * SPLIT,
                "{inst}"
            );
            let (rise, fall, changes, unmatched) = flop(&series, p);
            assert_eq!(
                get(&c, q, ev(0, Some(clk_pin), true)),
                rise * SPLIT,
                "{inst} rise"
            );
            assert_eq!(
                get(&c, q, ev(0, Some(clk_pin), false)),
                fall * SPLIT,
                "{inst} fall"
            );
            assert_eq!(get(&c, q, Item::Changes), changes, "{inst}");
            assert_eq!(get(&c, q, Item::Unmatched), unmatched, "{inst}");
        }
        // The register behind the clock gate changes at cycles 5 and 6 with no pulse: two
        // changes of the output that no clock edge caused.
        assert_eq!(flop(&C, &gated), (1, 1, 4, 2));
        // The clock gate: its clock pin has an edge pair in every pulsing cycle of its clock, its
        // output one in every cycle it passes.
        let (gclk, gin) = (
            pin(m("sky130_fd_sc_hd__dlclkp_1", "g"), "GCLK"),
            pin(m("sky130_fd_sc_hd__dlclkp_1", "g"), "CLK"),
        );
        let c = counts_of(&r, &nl, "g");
        assert_eq!(get(&c, gin, ev(0, None, true)), 7 * SPLIT);
        assert_eq!(get(&c, gclk, ev(0, Some(gin), true)), 4 * SPLIT);
        assert_eq!(get(&c, gclk, ev(0, Some(gin), false)), 4 * SPLIT);
        assert_eq!(get(&c, gclk, Item::Changes), 4);
        // A buffer and an inverter on the clock: their pulse parts, an edge pair per pulse at the
        // input and at the output.
        for (inst, cell, o) in [
            ("bc", "sky130_fd_sc_hd__buf_1", "X"),
            ("ic", "sky130_fd_sc_hd__inv_1", "Y"),
        ] {
            let (a, y) = (pin(m(cell, inst), "A"), pin(m(cell, inst), o));
            let c = counts_of(&r, &nl, inst);
            assert!(
                c.iter().all(|(k, _)| matches!(k, PartKind::Pulse(_))),
                "{inst}: {c:?}"
            );
            assert_eq!(get(&c, a, ev(0, None, true)), 7 * SPLIT, "{inst}");
            assert_eq!(get(&c, y, ev(0, Some(a), false)), 7 * SPLIT, "{inst}");
            assert_eq!(get(&c, y, Item::Changes), 7, "{inst}");
        }
        seen.push(r.counters.values().to_vec());
        // The register behind the inverter has no counts of its clock: it is no pulse net.
        assert!(
            !(0..r.plan.counted.inst.len())
                .any(|j| nl.inst_name(r.plan.counted.inst[j] as usize) == "e_reg"),
            "e_reg is counted"
        );
    }
    assert!(
        seen.windows(2).all(|w| w[0] == w[1]),
        "counters at any threads and W"
    );
}

#[test]
fn every_class_of_part_that_is_not_counted_has_its_code_with_the_count_and_the_first_instances() {
    let libs = lib();
    let snap = design_on(NETLIST, &libs);
    let text = vcd(&[("en", &EN), ("a", &A), ("b", &B), ("c", &C), ("e", &E)]);
    let r = run_with(&snap, &text, |_| {}).unwrap();
    let d = diags(&snap, &r);
    // `u_reg` has no register in the trace: its output part reads a state it does not have.
    assert_eq!(
        message(&d, "RPL0050"),
        "1 parts of cells (the leakage states or the internal power of a pin) are not counted: \
         each reads the state of a flop with no register in the trace; they take the probability \
         model; the first instances: u_reg"
    );
    // `e_reg` is clocked through an inverter: its clock pin and its output read a clock with no
    // pulse.
    assert_eq!(
        message(&d, "RPL0052"),
        "2 parts of cells (the leakage states or the internal power of a pin) are not counted: \
         each reads a clock pin whose net carries no pulse, or has no plain rising clock; they \
         take the probability model; the first instances: e_reg"
    );
    // The partition: every part of an instance with power data is counted or in one class.
    let c = &r.plan.counted;
    assert_eq!(
        c.total(),
        c.counted() + c.folds.iter().map(|f| f.count).sum::<u64>()
    );
    assert_eq!(
        c.folds[0].first,
        vec![7],
        "u_reg, as a position of the instances"
    );
    // The pin parts of the buffer and the inverter on the clock are no parts of them (their pulse
    // parts are): four parts of the other kind, and none in the class `pin`.
    assert_eq!(c.other_kind, 4);
    assert_eq!(c.folds[sc_replay::plan::PartClass::Pin.index()].count, 0);
}

#[test]
fn a_clock_pin_on_no_net_a_gate_that_is_not_followed_and_an_unpaired_input_have_their_classes() {
    let libs = edited_lib(|l| {
        let g = master(l, "sky130_fd_sc_hd__dlclkp_1");
        for p in &mut g.pins {
            p.internal.clear();
        }
        let (clk, gclk) = (pin(g, "CLK"), pin(g, "GCLK"));
        // A group of the gated clock that reads the state of the gate.
        g.pins[usize::from(gclk)].internal = vec![InternalPowerArc {
            related: vec![clk],
            when: Some(Function::TruthTable {
                vars: vec![FnVar::State(0)],
                bits: 0b10,
            }),
            pg_pin: None,
            rise: Some(one()),
            fall: Some(one()),
        }];
        let f = master(l, "sky130_fd_sc_hd__dfxtp_1");
        f.leakage_states.clear();
        for p in &mut f.pins {
            p.internal.clear();
        }
        let (clk, q) = (pin(f, "CLK"), pin(f, "Q"));
        f.pins[usize::from(clk)].internal = vec![group(&[])];
        f.pins[usize::from(q)].internal = vec![group(&[clk])];
        let a = master(l, "sky130_fd_sc_hd__and2_1");
        a.leakage_states.clear();
        for p in &mut a.pins {
            p.internal.clear();
        }
        let (pa, x) = (pin(a, "A"), pin(a, "X"));
        a.pins[usize::from(pa)].internal = vec![group(&[])];
        a.pins[usize::from(x)].internal = vec![group(&[pa])];
    });
    let snap = design_on(
        "module top(input clk, input en, input d, input unk, output q, output y, output qn);\n\
         wire cg;\n\
         sky130_fd_sc_hd__dlclkp_1 g (.CLK(clk), .GATE(unk), .GCLK(cg));\n\
         sky130_fd_sc_hd__dfxtp_1 n_reg (.D(d), .Q(qn));\n\
         sky130_fd_sc_hd__and2_1 u (.A(unk), .B(en), .X(y));\n\
         sky130_fd_sc_hd__dfxtp_1 a_reg (.CLK(cg), .D(d), .Q(q));\nendmodule\n",
        &libs,
    );
    let r = run_with(
        &snap,
        &vcd(&[("en", &[1, 0, 1]), ("a", &[0, 1, 1]), ("n", &[0, 1, 0])]),
        |_| {},
    )
    .unwrap();
    let d = diags(&snap, &r);
    // The gate's enable `unk` is no signal of the trace, so the gate is not followed: its gated
    // clock has no pulse and the part that reads its state is a latch part; the flop behind it
    // reads a clock with no pulse.
    assert_eq!(
        message(&d, "RPL0057"),
        "1 parts of cells (the leakage states or the internal power of a pin) are not counted: \
         each reads the state of a latch or of a clock gate whose enable is not followed; they \
         take the probability model; the first instances: g"
    );
    // `n_reg` has an unconnected clock pin: its two parts read a clock pin on no net.
    assert_eq!(
        message(&d, "RPL0058"),
        "2 parts of cells (the leakage states or the internal power of a pin) are not counted: \
         each reads a clock pin that is on no net; they take the probability model; the first \
         instances: n_reg"
    );
    // `a_reg`'s clock and `u`'s unpaired input: the clock and the pin classes.
    let m = message(&d, "RPL0052");
    assert!(m.starts_with("2 parts of cells"), "{m}");
    assert!(m.ends_with("the first instances: a_reg"), "{m}");
    // The leakage part of the gate reads its enable pin, which is not simulated, and the two
    // parts of `u` read its input pin.
    let m = message(&d, "RPL0051");
    assert_eq!(
        m,
        "3 parts of cells (the leakage states or the internal power of a pin) are not counted: \
         each reads a pin on no net or on a net that is not simulated; they take the probability \
         model; the first instances: g, u"
    );
}

#[test]
fn an_output_change_of_a_flop_with_an_asynchronous_clear_holding_has_its_own_count_and_code() {
    let libs = edited_lib(|l| {
        let f = master(l, "sky130_fd_sc_hd__dfrtp_1");
        f.leakage_states.clear();
        for p in &mut f.pins {
            p.internal.clear();
        }
        let (clk, q) = (pin(f, "CLK"), pin(f, "Q"));
        f.pins[usize::from(q)].internal = vec![group(&[clk])];
    });
    let snap = design_on(
        "module top(input clk, input rn, input d, output q);\n\
         sky130_fd_sc_hd__dfrtp_1 r_reg (.CLK(clk), .D(d), .RESET_B(rn), .Q(q));\nendmodule\n",
        &libs,
    );
    // Q: 0 1 1 0 1 1 0, RESET_B: 1 1 1 0 1 1 1: the fall at 3 and the rise at 4 have the clear
    // held now or before.
    let text = vcd(&[
        ("rn", &[1, 1, 1, 0, 1, 1, 1]),
        ("r", &[0, 1, 1, 0, 1, 1, 0]),
    ]);
    let r = run_with(&snap, &text, |_| {}).unwrap();
    let nl = Netlist::new(&snap.design).unwrap();
    let c = counts_of(&r, &nl, "r_reg");
    let q = pin(nl.master(0), "Q");
    assert_eq!(get(&c, q, Item::Async), 2);
    assert_eq!(get(&c, q, Item::Changes), 4);
    let rep = r.counted_report(&nl);
    assert_eq!(rep.asynchronous, 2);
    let m = message(&diags(&snap, &r), "RPL0059");
    assert_eq!(
        m,
        "2 output changes of sequential cells came in a cycle where an asynchronous clear or \
         preset held, now or in the cycle before: they are counted apart and give no internal \
         power; the first cells: r_reg"
    );
}

/// A buffer of the library on the clock net has a pulse part for its output pin, which the
/// library gives a group and its input pin none.
#[test]
fn a_buffer_of_the_library_on_the_clock_counts_the_pulse_of_its_output_pin() {
    let snap = crate::common::design(
        "module top(input clk, input d, output q);\nwire cb;\n\
         sky130_fd_sc_hd__clkbuf_4 bc (.A(clk), .X(cb));\n\
         sky130_fd_sc_hd__dfxtp_1 a_reg (.CLK(cb), .D(d), .Q(q));\nendmodule\n",
    );
    let r = run_with(
        &snap,
        &vcd(&[("d", &[0, 1, 0, 1, 1]), ("a", &[0, 1, 1, 0, 1])]),
        |_| {},
    )
    .unwrap();
    let nl = Netlist::new(&snap.design).unwrap();
    let c = counts_of(&r, &nl, "bc");
    let x = pin(nl.master(0), "X");
    // Four pulsing cycles of five: an edge pair at the output, caused by A, in each.
    assert_eq!(get(&c, x, Item::Changes), 4);
    assert!(
        c.iter().all(|(k, _)| matches!(k, PartKind::Pulse(_))),
        "{c:?}"
    );
}
