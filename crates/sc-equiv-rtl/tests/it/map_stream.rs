#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! Streaming concatenations (IEEE 1800-2023 11.4.14) on the recorded worker output
//! `tests/ast/stream_*.json`. Three oracles that share nothing with the mapping:
//!
//! - `tests/sim/stream_*.txt`: what a two-state simulator prints for the test bench beside it
//!   (`stream_*_tb.sv`), one row for each stimulus;
//! - the constants the compiler evaluates for the same functions, with x bits (`stream_const`);
//! - values worked out by hand from the clause.
//!
//! x: a streaming concatenation moves bits, so an x input bit makes exactly those output bits x
//! that change with it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sc_api::diag::{Code, Diagnostic};
use sc_equiv_model::ir::{Dir, Model};
use sc_equiv_model::rules::{Mutation, Rules};
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0101, EQV0111, EQV0132};
use sc_equiv_rtl::json::read;

use crate::map_comb::run;

fn file(dir: &str, name: &str) -> Vec<u8> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests")
        .join(dir)
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

pub(crate) fn map_with(name: &str, rules: &Rules) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&file("ast", &format!("{name}.json"))).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, rules)
}

pub(crate) fn ok(name: &str, rules: &Rules) -> Model {
    let m = map_with(name, rules).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    m
}

type Outs = BTreeMap<String, String>;

/// The outputs for the rows of stimuli, in order; with a clock, each row (without x) is the values
/// after an edge with its inputs.
fn eval(m: &Model, rows: &[Vec<(&str, &str)>]) -> Vec<Outs> {
    let clocked = m.modules[m.top.index()]
        .ports
        .iter()
        .any(|p| p.dir == Dir::In && p.name.pieces[0].prefix == "clk");
    if clocked {
        // Each row twice: the outputs of the second step are read after the edge of the first,
        // and the edge of the second writes the same values again.
        let steps: Vec<&[(&str, &str)]> = rows.iter().flat_map(|r| [&r[..], &r[..]]).collect();
        crate::map_ff::run_with(m, "clk", &steps, &Rules::exact())
            .into_iter()
            .skip(1)
            .step_by(2)
            .collect()
    } else {
        rows.iter()
            .map(|r| {
                // Only the run on a module without instances takes an x.
                if r.iter().any(|(_, v)| v.contains('x')) {
                    run(m, r)
                } else {
                    crate::map_array::run_flat(m, r)
                }
            })
            .collect()
    }
}

/// Compares the model with every row of the table `tests/sim/<name>.txt`; `Err` is the first
/// output that differs.
pub(crate) fn table(name: &str, rules: &Rules) -> Result<usize, String> {
    let m = ok(name, rules);
    let text = String::from_utf8(file("sim", &format!("{name}.txt"))).unwrap();
    let mut lines = text.lines();
    let (ins, outs) = lines.next().unwrap().split_once(" | ").unwrap();
    let (ins, outs): (Vec<&str>, Vec<&str>) = (ins.split(' ').collect(), outs.split(' ').collect());
    let rows: Vec<(&str, &str)> = lines.map(|l| l.split_once(" | ").unwrap()).collect();
    let stim: Vec<Vec<(&str, &str)>> = rows
        .iter()
        .map(|(iv, _)| ins.iter().copied().zip(iv.split(' ')).collect())
        .collect();
    let got = eval(&m, &stim);
    assert_eq!(got.len(), rows.len());
    for (got, (iv, ov)) in got.iter().zip(&rows) {
        assert_eq!(got.len(), outs.len(), "{name}: {got:?}");
        for (o, want) in outs.iter().zip(ov.split(' ')) {
            if got[*o] != want {
                return Err(format!("{o} is {}, not {want}, for {iv}", got[*o]));
            }
        }
    }
    Ok(rows.len())
}

const TABLES: [&str; 6] = [
    "stream_pack",
    "stream_cast",
    "stream_unpack",
    "stream_proc",
    "stream_aggr",
    "stream_port",
];

#[test]
fn values_match_the_simulator() {
    for t in TABLES {
        assert_eq!(table(t, &Rules::exact()), Ok(24), "{t}");
    }
}

/// Each input bit in turn is x: the output bits that change with it are x, the others keep their
/// value (Tables of 11.4: a moved bit keeps its x).
#[test]
fn an_x_bit_moves_with_its_bit() {
    for (t, ins) in [
        (
            "stream_pack",
            vec![("a", "10001101"), ("b", "010"), ("s", "1001")],
        ),
        (
            "stream_unpack",
            vec![("a", "10001101"), ("w", "111100011011")],
        ),
        ("stream_aggr", vec![("a", "1000110100101110")]),
        ("stream_struct", vec![("a", "1000110100101110")]),
    ] {
        let m = ok(t, &Rules::exact());
        let base = run(&m, &ins);
        for (k, (name, value)) in ins.iter().enumerate() {
            for bit in 0..value.len() {
                // This bit is the condition of `y_tern`.
                if (t, *name, bit) == ("stream_pack", "b", 2) {
                    continue;
                }
                let with = |c: char| {
                    let mut s: Vec<char> = value.chars().collect();
                    s[bit] = c;
                    let s: String = s.into_iter().collect();
                    let mut v = ins.clone();
                    v[k].1 = &s;
                    run(&m, &v)
                };
                let flipped = with(if value.as_bytes()[bit] == b'1' {
                    '0'
                } else {
                    '1'
                });
                let x = with('x');
                for (o, b) in &base {
                    let want: String = b
                        .chars()
                        .zip(flipped[o].chars())
                        .map(|(p, q)| if p == q { p } else { 'x' })
                        .collect();
                    assert_eq!(x[o], want, "{t}: {o} with bit {bit} of {name} x");
                }
            }
        }
    }
}

/// The compiler evaluates the functions on a constant with x bits; the mapping of the same
/// functions gives the same bits. This covers the unpacked structs, which the simulator does not
/// read.
#[test]
fn values_match_the_constants_of_the_compiler() {
    let m = ok("stream_const", &Rules::exact());
    let got = run(&m, &[("a", "1x01001110x10110")]);
    let mut n = 0;
    for (k, want) in got.iter().filter(|(k, _)| k.starts_with("k_")) {
        assert_eq!(&got[&format!("y_{}", &k[2..])], want, "{k}");
        assert!(want.contains('1') && want.contains('0'), "{k} is {want}");
        n += 1;
    }
    assert_eq!(n, 8);
    // By hand: the left 8 bits of the source are 1x01_0011, the blocks of 4 bits change places.
    assert_eq!(got["y_more"], "0000000000111x01");
}

/// By hand from 11.4.14.1: the members of `{x, y, z}` in their order, and an array of two
/// dimensions in the order of `foreach`.
#[test]
fn a_struct_streams_its_members_in_order() {
    let m = ok("stream_struct", &Rules::exact());
    let a = "1000110100101110";
    let got = run(&m, &[("a", a)]);
    assert_eq!(got["y_st"], a);
    assert_eq!(got["y_from_st"], a);
    assert_eq!(got["y_arr_st"], a);
    assert_eq!(got["y_md"], a);
    // Blocks of 3 bits from the right: 110 101 100 110 000 and the rest 1.
    assert_eq!(got["y_st_rev"], "1101011001100001");
    // The two bytes change places.
    assert_eq!(got["y_to_st"], "0010111010001101");
    assert_eq!(got["y_un_st"], "0010111010001101");
}

/// The x and z rules of a constant converted to a two-state type (6.11.2), and an x operand.
#[test]
fn an_x_constant_keeps_its_place() {
    let m = ok("stream_pack", &Rules::exact());
    let got = run(&m, &[("a", "10001101"), ("b", "xxx"), ("s", "1001")]);
    assert_eq!(got["y_two"], "xxx10100110");
    assert_eq!(got["y_wide"], "xxx1010011000000");
    let m = ok("stream_two_const", &Rules::exact());
    let got = run(&m, &[]);
    assert_eq!(got["y4"], "0101x01x");
    assert_eq!(got["y2"], "01010010");
}

/// The same for a target: slang writes no conversion there. A signal keeps its x in both.
#[test]
fn an_x_constant_is_zero_in_a_two_state_target() {
    let m = ok("stream_two_target", &Rules::exact());
    let got = run(&m, &[("a", "1x0x0101")]);
    assert_eq!(got["y_cont"], "10100100");
    assert_eq!(got["y_proc"], "00100101");
    assert_eq!(got["y_two"], "0010");
    assert_eq!(got["y_four"], "x10x");
    assert_eq!(got["y_src"], "01010010");
    assert_eq!(got["y_sig"], "01011x0x");
    // Constants that slang writes as expressions.
    assert_eq!(got["y_cat"], "0010");
    assert_eq!(got["y_op"], "0010");
    assert_eq!(got["y_repl"], "0101");
    assert_eq!(got["y_par"], "0010");
    assert_eq!((&*got["y_lcat"], &*got["y_lfour"]), ("0010", "x01x"));
    assert_eq!(got["y_pack"], "00100010");
}

pub(crate) fn refused(name: &str, code: &Code, what: &str) {
    let d = map_with(name, &Rules::exact()).expect_err(name);
    assert_eq!(d.len(), 1, "{name}: {d:?}");
    assert_eq!(d[0].code(), *code, "{name}: {d:?}");
    assert!(d[0].message.contains(what), "{name}: {}", d[0].message);
    assert!(
        d[0].message.contains(&format!("{name}.sv:")),
        "{name}: no place in {}",
        d[0].message
    );
}

#[test]
fn forms_outside_the_rules_are_refused() {
    refused("stream_with", &EQV0132, "a `with` range");
    refused(
        "stream_dyn_target",
        &EQV0132,
        "an index that is not a constant",
    );
    refused("stream_dyn_queue", &EQV0111, "cannot be represented");
    refused("stream_z", &EQV0132, "an operand has a z bit");
    refused("stream_bitcast", &EQV0101, "a bit-stream cast");
    refused("stream_out_arg", &EQV0132, "no assignment");
    refused("stream_rem", &EQV0132, "in blocks of 3 bits leaves a rest");
    refused(
        "stream_z_proc",
        &sc_equiv_rtl::codes::EQV0138,
        "a value with z bits",
    );
}

// ---- mutations ----

fn caught(m: Mutation, name: &str, what: &str) {
    let e = table(name, &Rules::mutated(m)).unwrap_err();
    assert!(e.starts_with(what), "{m:?}: {e}");
}

#[test]
fn mutation_stream_keeps_order_is_caught() {
    caught(Mutation::StreamKeepsOrder, "stream_pack", "y_r1 is");
    caught(Mutation::StreamKeepsOrder, "stream_unpack", "y_r1 is");
}

#[test]
fn mutation_stream_cuts_from_left_is_caught() {
    caught(Mutation::StreamCutsFromLeft, "stream_pack", "y_r3 is");
}

#[test]
fn mutation_stream_fills_left_is_caught() {
    caught(Mutation::StreamFillsLeft, "stream_pack", "y_wide is");
}
