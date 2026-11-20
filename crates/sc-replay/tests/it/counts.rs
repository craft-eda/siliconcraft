//! The counts of a cell: a NAND2 with a `when` group per state of the other input, two arcs and
//! an input arc, over several blocks, sampler chunks, thread counts and words per block, against
//! a per-cycle count written in the test for this one cell (not the graph of the replay).
#![allow(
    clippy::unwrap_used,
    clippy::needless_range_loop,
    clippy::many_single_char_names,
    reason = "test code"
)]

use sc_db::library::{FnVar, Function, InternalPowerArc, LeakageState};
use sc_power::counted::{CellCounts, Item, PartKind, cell_parts};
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

fn one() -> sc_db::library::Table {
    sc_db::library::Table {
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

fn pin(lib: &sc_db::library::Library, name: &str) -> u16 {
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

/// The count of each item for the NAND2 by hand: `Y = !(A & B)`.
fn expected(item: Item, kind: PartKind, y: u16, a_pin: u16, a: &[bool], b: &[bool]) -> u64 {
    let n = a.len();
    let out = |t: usize| !(a[t] && b[t]);
    let count = |f: &dyn Fn(usize) -> bool| (1..n).filter(|&t| f(t)).count() as u64;
    let cause_a = |t: usize| {
        let (ta, tb) = (a[t] != a[t - 1], b[t] != b[t - 1]);
        // Alone, A changes `Y` when B is 1 and B when A is 1.
        let (sa, sb) = (ta && b[t], tb && a[t]);
        if sa || sb { sa } else { ta }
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
            count(&|t| {
                let edge = out(t) != out(t - 1) && out(t) == rise;
                // Groups 0 and 1 are on A with `!B` and `B`, groups 2 and 3 on B with `!A` and `A`.
                let when = match group {
                    0 => !b[t],
                    1 => b[t],
                    2 => !a[t],
                    _ => a[t],
                };
                let on_a = group < 2;
                edge && when && on_a == want_a && cause_a(t) == on_a
            })
        }
        (PartKind::Pin(_), Item::Event { group, rise, .. }) => count(&|t| {
            // The input pin A: its edge with `!B` (group 0) or `B` (group 1) now.
            (a[t] != a[t - 1]) && a[t] == rise && (if group == 0 { !b[t] } else { b[t] })
        }),
        (PartKind::Pin(_), Item::Unmatched) => 0,
        (PartKind::Pin(_), Item::Multi) => {
            count(&|t| out(t) != out(t - 1) && a[t] != a[t - 1] && b[t] != b[t - 1])
        }
        (PartKind::Leakage, Item::Leak(g)) => (0..n)
            .filter(|&t| if g == 0 { a[t] && b[t] } else { !a[t] && !b[t] })
            .count() as u64,
        (PartKind::Leakage, Item::Uncovered) => (0..n).filter(|&t| a[t] != b[t]).count() as u64,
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
        let c: CellCounts = r.cell_counts(&nl);
        let (_, _, words_all) = c.raw();
        let mut got = Vec::new();
        for (pi, v) in CellCounts::parts(words_all) {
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
    // The cycles where the rule chose are many in this trace.
    let rep = at(1, || run_with(&snap, &text, |_| {}).unwrap()).counted_report(&nl);
    assert!(rep.multi > 5, "{}", rep.multi);
    assert_eq!(rep.unmatched, 0);
}
