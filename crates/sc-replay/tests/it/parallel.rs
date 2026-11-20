//! A generated netlist of a few thousand cells on many inputs, over several sampler chunks and
//! several blocks, at several thread counts and words per block, against a plain per-cycle
//! evaluation written in the test (not the kernel).

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::needless_range_loop,
    clippy::too_many_lines,
    clippy::manual_is_multiple_of,
    reason = "test code"
)]

use std::collections::HashMap;
use std::fmt::Write as _;

use sc_replay::Netlist;

use crate::common::{at, design, run_with};

const INPUTS: usize = 200;
const CELLS: usize = 3000;
const CYCLES: usize = 300;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// The kinds of cell, their library names and their functions.
const KINDS: [(&str, usize); 7] = [
    ("and2_1", 2),
    ("or2_1", 2),
    ("xor2_1", 2),
    ("nand2_1", 2),
    ("nor2_1", 2),
    ("xnor2_1", 2),
    ("mux2_1", 3),
];

fn eval(kind: usize, v: &[bool]) -> bool {
    match kind {
        0 => v[0] & v[1],
        1 => v[0] | v[1],
        2 => v[0] ^ v[1],
        3 => !(v[0] & v[1]),
        4 => !(v[0] | v[1]),
        5 => !(v[0] ^ v[1]),
        _ => {
            // mux2: X = S ? A1 : A0 with the pins in the order A0, A1, S.
            if v[2] { v[1] } else { v[0] }
        }
    }
}

/// A trace with `INPUTS` one-bit signals and the clock, `CYCLES` cycles.
fn big_vcd(values: &[Vec<bool>]) -> String {
    let mut s = String::from(
        "$timescale 1ns $end\n$scope module tb $end\n$scope module dut $end\n$var wire 1 c clk $end\n",
    );
    for i in 0..INPUTS {
        writeln!(s, "$var wire 1 s{i} i{i} $end").unwrap();
    }
    s.push_str("$upscope $end\n$upscope $end\n$enddefinitions $end\n#0\n0c\n");
    for k in 0..CYCLES {
        writeln!(s, "#{}", 10 * k + 2).unwrap();
        for i in 0..INPUTS {
            writeln!(s, "{}s{i}", u8::from(values[k][i])).unwrap();
        }
        writeln!(s, "#{}\n1c\n#{}\n0c", 10 * k + 5, 10 * k + 8).unwrap();
    }
    writeln!(s, "#{}", 10 * CYCLES + 9).unwrap();
    s
}

#[test]
fn counts_equal_a_plain_evaluation_over_chunks_blocks_threads_and_words() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    // Cells: kind and the nets they read (inputs are nets 0..INPUTS, cell k is net INPUTS + k).
    let mut cells: Vec<(usize, Vec<usize>)> = Vec::new();
    for k in 0..CELLS {
        let kind = (rng.next() % KINDS.len() as u64) as usize;
        let avail = INPUTS + k;
        // Mostly recent nets, so the graph is deep.
        let pick = |r: &mut Rng| {
            if r.next() % 3 == 0 {
                (r.next() % avail as u64) as usize
            } else {
                avail - 1 - (r.next() % avail.min(40) as u64) as usize
            }
        };
        let ins: Vec<usize> = (0..KINDS[kind].1).map(|_| pick(&mut rng)).collect();
        cells.push((kind, ins));
    }
    let mut v = String::from("module top(input clk");
    for i in 0..INPUTS {
        write!(v, ", input i{i}").unwrap();
    }
    v.push_str(");\n");
    let net = |n: usize| {
        if n < INPUTS {
            format!("i{n}")
        } else {
            format!("w{}", n - INPUTS)
        }
    };
    for k in 0..CELLS {
        writeln!(v, "wire w{k};").unwrap();
    }
    for (k, (kind, ins)) in cells.iter().enumerate() {
        let (name, n_in) = KINDS[*kind];
        let pins: &[&str] = if n_in == 3 {
            &["A0", "A1", "S"]
        } else {
            &["A", "B"]
        };
        let outp =
            if name.starts_with("nand") || name.starts_with("nor") || name.starts_with("xnor") {
                "Y"
            } else {
                "X"
            };
        let conns: Vec<String> = pins
            .iter()
            .zip(ins)
            .map(|(p, &n)| format!(".{p}({})", net(n)))
            .collect();
        writeln!(
            v,
            "sky130_fd_sc_hd__{name} c{k} ({}, .{outp}(w{k}));",
            conns.join(", ")
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let snap = design(&v);
    // Inputs: random with some that change rarely.
    let values: Vec<Vec<bool>> = (0..CYCLES)
        .map(|_| (0..INPUTS).map(|_| rng.next() % 2 == 1).collect())
        .collect();
    let text = big_vcd(&values);
    // The reference: per cycle, every net.
    let total = INPUTS + CELLS;
    let mut state = vec![vec![false; total]; CYCLES];
    for k in 0..CYCLES {
        state[k][..INPUTS].copy_from_slice(&values[k]);
        for (c, (kind, ins)) in cells.iter().enumerate() {
            let iv: Vec<bool> = ins.iter().map(|&n| state[k][n]).collect();
            state[k][INPUTS + c] = eval(*kind, &iv);
        }
    }
    let want = |n: usize| -> (u64, u64) {
        let toggles = (1..CYCLES)
            .filter(|&k| state[k][n] != state[k - 1][n])
            .count() as u64;
        let ones = (0..CYCLES).filter(|&k| state[k][n]).count() as u64;
        (toggles, ones)
    };
    let nl = Netlist::new(&snap.design).unwrap();
    let pos: HashMap<String, usize> = (0..nl.nets.len()).map(|p| (nl.net_name(p), p)).collect();
    let mut graph = None;
    for (threads, words, chunk_bits) in
        [(1, 1, 64), (2, 3, 64), (8, 16, 64), (8, 1, 0), (1, 2, 128)]
    {
        let r = at(threads, || {
            run_with(&snap, &text, |p| {
                p.words = Some(words);
                p.chunk_bits = chunk_bits;
            })
            .unwrap()
        });
        assert_eq!(r.cycles, CYCLES as u64);
        let depth = r.plan.graph.depth();
        assert!(depth > 10, "a deep graph: {depth}");
        graph = Some(depth);
        for n in 0..total {
            let name = if n < INPUTS {
                format!("i{n}")
            } else {
                format!("w{}", n - INPUTS)
            };
            let c = r
                .net(pos[&name])
                .unwrap_or_else(|| panic!("{name} is not simulated"));
            assert_eq!(
                (c.toggles, c.ones),
                want(n),
                "{name} at {threads} threads, {words} words, chunks of {chunk_bits} bits"
            );
            assert_eq!(c.last, state[CYCLES - 1][n], "{name}");
        }
    }
    assert!(graph.is_some());
}
