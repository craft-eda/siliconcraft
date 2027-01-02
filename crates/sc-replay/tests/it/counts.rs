//! The counts of a cell: a NAND2 with a `when` group per state of the other input, two arcs and
//! an input arc, over several blocks, sampler chunks, thread counts and words per block, against
//! a per-cycle count written in the test for this one cell (not the graph of the replay).
#![allow(
    clippy::unwrap_used,
    clippy::needless_range_loop,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use craft_db::library::{FnVar, Function, InternalPowerArc, LeakageState};
use sc_power::counted::{InstCounts, Item, PartKind, SPLIT, cell_parts};
use sc_replay::Netlist;

use crate::common::{at, design_on, edited_lib, run_with, vcd};

const CELL: &str = "sky130_fd_sc_hd__nand2_1";
const CYCLES: usize = 300;

fn lit(p: u16, positive: bool) -> Function {
    Function::TruthTable {
        vars: vec![FnVar::Pin(p)],
        bits: if positive { 0b10 } else { 0b01 },
    }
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

fn group(related: &[u16], when: Function) -> InternalPowerArc {
    InternalPowerArc {
        related: related.to_vec(),
        when: Some(when),
        pg_pin: None,
        rise: Some(one()),
        fall: Some(one()),
    }
}

fn pin(lib: &craft_db::library::Library, name: &str) -> u16 {
    let m = lib.masters.iter().find(|m| m.name == CELL).unwrap();
    u16::try_from(m.pins.iter().position(|p| p.name == name).unwrap()).unwrap()
}

/// The streams of `a` and `b`: both change often, so cycles with two changes are many.
fn streams() -> (Vec<u8>, Vec<u8>) {
    let mut s = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let a = (0..CYCLES).map(|_| u8::from(next() % 3 != 0)).collect();
    let b = (0..CYCLES).map(|_| u8::from(next() % 2 == 0)).collect();
    (a, b)
}

/// The decisive pins of the cycle `t`: the changed pins whose change alone changes `Y = !(A & B)`
/// at the new values (A alone when B is 1, B alone when A is 1), else the changed pins.
fn decisive(t: usize, a: &[bool], b: &[bool]) -> (bool, bool) {
    let (ta, tb) = (a[t] != a[t - 1], b[t] != b[t - 1]);
    let (sa, sb) = (ta && b[t], tb && a[t]);
    if sa || sb { (sa, sb) } else { (ta, tb) }
}

/// The count of each item for the NAND2 by hand, cycle by cycle, written for this one cell and
/// not through the graph: an event is `SPLIT` units shared equally by the decisive pins.
fn expected(item: Item, kind: PartKind, y: u16, a_pin: u16, a: &[bool], b: &[bool]) -> u64 {
    let n = a.len();
    let out = |t: usize| !(a[t] && b[t]);
    let sum = |f: &dyn Fn(usize) -> u64| (1..n).map(f).sum::<u64>();
    let share = |t: usize| {
        let (da, db) = decisive(t, a, b);
        SPLIT / (u64::from(da) + u64::from(db)).max(1)
    };
    match (kind, item) {
        (
            PartKind::Pin(p),
            Item::Event {
                group,
                related,
                rise,
            },
        ) if p == y => {
            let want_a = related == Some(a_pin);
            sum(&|t| {
                let edge = out(t) != out(t - 1) && out(t) == rise;
                // Groups 0 and 1 are on A with `!B` and `B`, groups 2 and 3 on B with `!A` and `A`.
                let when = match group {
                    0 => !b[t],
                    1 => b[t],
                    2 => !a[t],
                    _ => a[t],
                };
                let (da, db) = decisive(t, a, b);
                let on_a = group < 2;
                if edge && when && (if on_a { da } else { db }) && on_a == want_a {
                    share(t)
                } else {
                    0
                }
            })
        }
        (PartKind::Pin(_), Item::Event { group, rise, .. }) => sum(&|t| {
            // The input pin A: its edge with `!B` (group 0) or `B` (group 1) now.
            if (a[t] != a[t - 1]) && a[t] == rise && (if group == 0 { !b[t] } else { b[t] }) {
                SPLIT
            } else {
                0
            }
        }),
        (PartKind::Pin(_), Item::Unmatched) => 0,
        (PartKind::Pin(_), Item::Changes) => sum(&|t| u64::from(out(t) != out(t - 1))),
        (PartKind::Pin(_), Item::Multi) => sum(&|t| {
            let (da, db) = decisive(t, a, b);
            u64::from(out(t) != out(t - 1) && da && db)
        }),
        (PartKind::Leakage, Item::Leak(g)) => (0..n)
            .filter(|&t| if g == 0 { a[t] && b[t] } else { !a[t] && !b[t] })
            .count() as u64,
        (PartKind::Leakage, Item::Uncovered(0)) => (0..n).filter(|&t| a[t] != b[t]).count() as u64,
        _ => panic!("{item:?}"),
    }
}

#[test]
fn the_counts_equal_a_per_cycle_count_for_any_blocks_threads_and_words() {
    let libs = edited_lib(|lib| {
        let (a, b, y) = (pin(lib, "A"), pin(lib, "B"), pin(lib, "Y"));
        let m = lib.masters.iter_mut().find(|m| m.name == CELL).unwrap();
        m.leakage_nw = Some(1.0);
        m.leakage_states = vec![
            LeakageState {
                when: Function::TruthTable {
                    vars: vec![FnVar::Pin(a), FnVar::Pin(b)],
                    bits: 0b1000,
                },
                value_nw: 4.0,
                pg_pin: None,
            },
            LeakageState {
                when: Function::TruthTable {
                    vars: vec![FnVar::Pin(a), FnVar::Pin(b)],
                    bits: 0b0001,
                },
                value_nw: 2.0,
                pg_pin: None,
            },
        ];
        for p in &mut m.pins {
            p.internal.clear();
        }
        m.pins[usize::from(y)].internal = vec![
            group(&[a], lit(b, false)),
            group(&[a], lit(b, true)),
            group(&[b], lit(a, false)),
            group(&[b], lit(a, true)),
        ];
        m.pins[usize::from(a)].internal = vec![
            InternalPowerArc {
                related: vec![],
                ..group(&[], lit(b, false))
            },
            InternalPowerArc {
                related: vec![],
                ..group(&[], lit(b, true))
            },
        ];
    });
    let snap = design_on(
        "module top(input clk, input a, input b, output y);\n\
         sky130_fd_sc_hd__nand2_1 u (.A(a), .B(b), .Y(y));\nendmodule\n",
        &libs,
    );
    let (sa, sb) = streams();
    let text = vcd(&[("a", &sa), ("b", &sb)]);
    let (a, b): (Vec<bool>, Vec<bool>) = (
        sa.iter().map(|&x| x == 1).collect(),
        sb.iter().map(|&x| x == 1).collect(),
    );
    let m = libs.libs[0]
        .library
        .masters
        .iter()
        .find(|m| m.name == CELL)
        .unwrap();
    let (ai, yi) = (
        pin(&libs.libs[0].library, "A"),
        pin(&libs.libs[0].library, "Y"),
    );
    let parts = cell_parts(m);
    assert_eq!(parts.parts.len(), 3, "leakage, A and Y");
    let nl = Netlist::new(&snap.design).unwrap();
    let mut seen = Vec::new();
    for (threads, words, chunk) in [(1, 1, 0), (8, 16, 0), (8, 1, 1), (1, 2, 1)] {
        let r = at(threads, || {
            run_with(&snap, &text, |p| {
                p.words = Some(words);
                p.chunk_bits = chunk;
            })
            .unwrap()
        });
        assert_eq!(r.cycles, CYCLES as u64);
        let c = r.cell_counts(&nl).unwrap();
        let (_, _, words_all) = c.raw();
        let ic = InstCounts::of(words_all).unwrap();
        assert_eq!(
            ic.key,
            parts.key(CELL),
            "the key of the cell and its layout"
        );
        assert_eq!(ic.mask, 0b111, "all three parts are counted");
        let mut got = Vec::new();
        for (pi, v) in parts.split(ic.mask, ic.counts).unwrap() {
            let part = &parts.parts[pi];
            assert_eq!(v.len(), part.items.len());
            for (item, &x) in part.items.iter().zip(v) {
                let want = expected(*item, part.kind, yi, ai, &a, &b);
                assert_eq!(
                    x, want,
                    "{:?} {item:?} at {threads} threads, W {words}",
                    part.kind
                );
                got.push(x);
            }
        }
        assert!(got.iter().any(|&x| x > 5), "the counts are not all zero");
        seen.push(got);
    }
    assert!(seen.windows(2).all(|w| w[0] == w[1]));
    // The cycles where the energy was shared are many in this trace, and the note says how many
    // of all the output changes.
    let r = at(1, || run_with(&snap, &text, |_| {}).unwrap());
    let rep = r.counted_report(&nl);
    let ypart = parts
        .parts
        .iter()
        .find(|p| p.kind == PartKind::Pin(yi))
        .unwrap();
    let hand = |item| expected(item, ypart.kind, yi, ai, &a, &b);
    assert_eq!(
        (rep.multi, rep.changes),
        (hand(Item::Multi), hand(Item::Changes))
    );
    assert!(rep.multi > 5, "{}", rep.multi);
    assert_eq!(rep.unmatched, 0);
    let m = crate::common::message(&crate::common::diags(&snap, &r), "RPL0055");
    assert_eq!(
        m,
        format!(
            "{} of {} output changes of counted cells had more than one decisive pin in the cycle \
             ({:.2} percent), so their energy was shared equally over the decisive pins; the first \
             cells: u",
            rep.multi,
            rep.changes,
            100.0 * rep.multi as f64 / rep.changes as f64
        )
    );
    // The counts are no nodes of the graph: the same graph with and without them.
    let nocounts = run_with(&snap, &text, |p| p.counts = false).unwrap();
    assert_eq!(nocounts.plan.graph.len(), r.plan.graph.len());
    assert_eq!(nocounts.plan.counted.inst.len(), 0);
}

/// The plan hands the memory check the exact sizes of what it is about to allocate, before it
/// allocates the graph: the nodes, the bytes of the counts of the cells and the largest program
/// are those of the plan it builds when the check passes, and an error of the check stops the plan.
#[test]
fn the_plan_gives_the_memory_check_the_exact_sizes_before_it_builds_the_graph() {
    use craft_api::diag::Diagnostic;
    use sc_replay::plan::{INST_BYTES, Matches, PART_BYTES, Sizes};

    let snap = design_on(
        "module top(input clk, input a, input b, output y);\n\
         sky130_fd_sc_hd__nand2_1 u (.A(a), .B(b), .Y(y));\nendmodule\n",
        crate::common::sky130(),
    );
    let text = vcd(&[("a", &[0, 1, 0]), ("b", &[1, 1, 0])]);
    let nl = Netlist::new(&snap.design).unwrap();
    let wave = craft_wave::Wave::from_vcd_bytes(text.as_bytes()).unwrap();
    let trace = sc_replay::read_trace(&wave, "tb/dut").unwrap();
    let m = sc_replay::map_names(
        &nl.flop_names(),
        &nl.other_seq(),
        &nl.port_names(),
        &trace.bits,
    );
    let to = |v: usize| u32::try_from(v).unwrap();
    let matches = Matches {
        flops: m.pairs.iter().map(|&(f, b)| (to(f), to(b))).collect(),
        ports: m.port_pairs.iter().map(|&(f, b)| (to(f), to(b))).collect(),
        no_counts: false,
    };
    let seen = std::cell::RefCell::new(None::<Sizes>);
    let stop = |s: Sizes| -> Result<(), Diagnostic> {
        *seen.borrow_mut() = Some(s);
        Err(Diagnostic::new(
            sc_replay::codes::RPL0009,
            "stop".to_owned(),
        ))
    };
    let e = sc_replay::Plan::new(&nl, "clk", &matches, &stop)
        .err()
        .unwrap();
    assert_eq!(
        e.code().as_str(),
        "RPL0009",
        "the error of the check is the error of the plan"
    );
    let sizes = seen.take().unwrap();
    let plan = sc_replay::Plan::new(&nl, "clk", &matches, &|_| Ok(())).unwrap();
    assert_eq!(sizes, plan.sizes);
    assert_eq!(sizes.nodes, plan.graph.len() as u64);
    // The bytes of the counts, by hand: the parts of the one NAND2 (the leakage states and its pins
    // with groups), whose program reads its variables and counts its items.
    let lc = nl.insts[0].lc.index();
    let (vars, items): (u64, u64) = (
        plan.programs[lc].dag.vars.len() as u64,
        plan.cell_parts[lc]
            .parts
            .iter()
            .map(|p| p.items.len() as u64)
            .sum(),
    );
    let parts = plan.cell_parts[lc].parts.len() as u64;
    assert_eq!(
        plan.counted.counted(),
        parts,
        "every part of the NAND2 is counted"
    );
    assert_eq!(
        sizes.count_bytes,
        PART_BYTES * parts + INST_BYTES + 4 * vars + 8 * items
    );
    assert_eq!(sizes.max_ops, plan.programs[lc].dag.ops.len() as u64);
}
