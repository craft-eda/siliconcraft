//! The Word IR of the VHDL cases of `sc-frontend` against what is recorded of the GHDL worker: the
//! Word IR beside a case, and its exchange as `sc-frontend` lowers it. Modules and ports pair by
//! name and order, state bits and instances by name. The values are compared by random patterns with
//! the state cut (`sim.rs`), and step by step from one state (`machine.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use sc_downto::{NoteKind, Options, Source, word};
use sc_frontend::exchange::model::SlangDiag;
use sc_frontend::exchange::{self, Exchange};
use sc_frontend::lower::{LowerOptions, lower};
use sc_frontend::mixed::{Fragment, Lang, join};
use sc_word::{Bits, OpKind, StrId, Val, ValueId, WModuleId, WordIr, eval_comb, reg_next};
use std::collections::BTreeSet;
use std::path::Path;

use crate::generated::Gen;
use crate::machine::Machine;
use crate::sim::{Difference, compare};
use crate::word::{of_frontend, parse, refused, run};

/// The cases that are equal to their recording.
const EQUAL: [(&str, &str); 9] = [
    ("vhdl", "alu_numeric_std"),
    ("vhdl", "case_match"),
    ("vhdl", "counter"),
    ("vhdl", "for_generate"),
    ("vhdl", "hierarchy"),
    ("vhdl", "ignored_assert_after"),
    ("vhdl", "subprograms"),
    ("mixed", "buf_x1"),
    ("mixed", "nand2_x1"),
];

/// The cases that are not, each with a test of its own that has the reason.
const OTHERS: [(&str, &str); 4] = [
    ("vhdl", "error_wait_real"),
    ("vhdl", "fsm_enum"),
    ("vhdl", "records_arrays"),
    ("mixed", "vhdl_top_sv_sub"),
];

fn text(folder: &str, name: &str) -> String {
    of_frontend(&format!("{folder}/{name}.vhd"))
}

fn recorded(folder: &str, name: &str) -> Exchange {
    let folder = if folder == "vhdl" {
        "vhdl_exchange"
    } else {
        folder
    };
    exchange::read(of_frontend(&format!("{folder}/{name}.json")).as_bytes()).unwrap()
}

fn lowered(ex: &Exchange) -> WordIr {
    let lowered = lower(ex, &LowerOptions::defaults(), None);
    lowered.unwrap_or_else(|e| panic!("{e:#?}")).ir
}

/// What is recorded of a case: its exchange, lowered, and the Word IR beside it where there is one.
fn references(folder: &str, name: &str) -> Vec<WordIr> {
    let mut all = vec![lowered(&recorded(folder, name))];
    if folder == "vhdl" {
        let path = format!("vhdl_word/{name}.word");
        all.push(parse(&of_frontend(&path)));
    }
    all
}

/// The modules with their ports, in order.
fn interfaces(ir: &WordIr) -> Vec<String> {
    let of = |m: &WModuleId| {
        let ops = ir.ops_of(*m).into_iter();
        let ports = ops.filter_map(|op| {
            let value = match ir.op_kind(op) {
                OpKind::Input => ValueId::new(ir.op_results(op).start),
                OpKind::Output => ir.op_args(op)[0],
                _ => return None,
            };
            let name = ir.str(StrId::new(ir.op_attr(op)[0]));
            Some(format!(
                "{:?} {name}: {}",
                ir.op_kind(op),
                ir.value_width(value)
            ))
        });
        let ports: Vec<String> = ports.collect();
        format!("{} ({})", ir.module_name(*m), ports.join(", "))
    };
    ir.modules().iter().map(of).collect()
}

fn difference(reference: &WordIr, found: &WordIr) -> Difference {
    let last = |ir: &WordIr| *ir.modules().last().unwrap();
    compare(reference, last(reference), found, last(found))
}

/// Compares the outputs in steps with random inputs, a reset in one of 16. A bit that the
/// reference leaves undefined is free.
#[track_caller]
fn check_steps(reference: &WordIr, found: &WordIr) {
    let (mut a, mut b) = (Machine::new(reference), Machine::new(found));
    let owned = |(name, width): (&str, u32)| (name.to_owned(), width);
    let inputs: Vec<(String, u32)> = a.inputs().into_iter().map(owned).collect();
    let outputs: Vec<String> = a.outputs().into_iter().map(str::to_owned).collect();
    let mut gen_ = Gen { state: 1 };
    let mut seen = BTreeSet::new();
    for step in 0..2000 {
        for (name, width) in &inputs {
            let value = match name.as_str() {
                "rst" => u64::from(gen_.below(16) == 0),
                "rst_n" => u64::from(gen_.below(16) != 0),
                _ => gen_.below(1 << width),
            };
            a.set(name, value);
            b.set(name, value);
        }
        a.step();
        b.step();
        let mut all = Vec::new();
        for name in &outputs {
            let (want, got) = (a.bits(name), b.bits(name));
            assert_eq!(want.len(), got.len(), "{name}");
            let is_same = |(w, g): (&Option<bool>, &Option<bool>)| w.is_none() || w == g;
            let same = want.iter().zip(&got).all(is_same);
            assert!(same, "step {step}, `{name}`: {got:?}, not {want:?}");
            all.extend(want);
        }
        seen.insert(all);
    }
    assert!(seen.len() > 1, "the outputs never change");
}

/// Checks that the bits of `differs` are the only difference to the reference, also in steps.
#[track_caller]
fn check(reference: &WordIr, found: &WordIr, differs: &[&str]) {
    assert_eq!(interfaces(reference), interfaces(found));
    let all = difference(reference, found);
    assert!(all.compared > 0);
    let want = Difference {
        differs: differs.iter().map(|d| (*d).to_owned()).collect(),
        compared: all.compared,
        ..Difference::default()
    };
    assert_eq!(all, want);
    check_steps(reference, found);
}

#[test]
fn every_recorded_vhdl_case_is_listed() {
    let mut found = Vec::new();
    let dir = std::env::var_os("CARGO_MANIFEST_DIR").expect("the test runs under cargo");
    for folder in ["vhdl", "mixed"] {
        let dir = Path::new(&dir).join("../sc-frontend/tests").join(folder);
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "vhd") {
                let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
                found.push((folder.to_owned(), name));
            }
        }
    }
    found.sort();
    let listed = EQUAL.iter().chain(&OTHERS);
    let mut listed: Vec<_> = listed
        .map(|(folder, name)| ((*folder).to_owned(), (*name).to_owned()))
        .collect();
    listed.sort();
    assert_eq!(found, listed);
}

#[test]
fn a_recorded_case_has_the_same_modules_and_values() {
    for (folder, name) in EQUAL {
        let found = run(name, &text(folder, name));
        assert_eq!(found.parameter_sets, [], "{name}");
        for reference in references(folder, name) {
            check(&reference, &found.ir, &[]);
        }
    }
}

/// The type has three literals, and a signal of it has no other value (IEEE 1076-2008 5.2.2.1). Two
/// bits have a fourth one, for which the two give another next state. No step gets there.
#[test]
fn the_recorded_state_machine_differs_only_for_a_state_that_it_has_not() {
    let name = "fsm_enum";
    let found = run(name, &text("vhdl", name));
    for reference in references("vhdl", name) {
        let differs = ["fsm_enum: next state[0]", "fsm_enum: next state[1]"];
        check(&reference, &found.ir, &differs);
        for state in 0..3 {
            for inputs in 0..8 {
                let [want, got] = [&reference, &found.ir].map(|ir| in_state(ir, state, inputs));
                assert_eq!(want, got, "state {state}, inputs {inputs:03b}");
            }
        }
    }
}

/// What the one register of the top module takes next and the value of the output, in the state
/// `state` with the bits of `inputs` for the inputs but the clock.
fn in_state(ir: &WordIr, state: u64, inputs: u64) -> [Val; 2] {
    let m = *ir.modules().last().unwrap();
    let ops = ir.ops_of(m);
    let of = |kind| {
        ops.iter()
            .copied()
            .filter(move |op| ir.op_kind(*op) == kind)
    };
    let [register, output] = [OpKind::Reg, OpKind::Output].map(|kind| of(kind).next().unwrap());
    let result = |op| ValueId::new(ir.op_results(op).start);
    let free = of(OpKind::Input).enumerate().map(|(i, op)| {
        let bit = inputs << 1 >> i & 1;
        (result(op), Bits::from_u64(1, bit).unwrap())
    });
    let free = free.chain([(result(register), Bits::from_u64(2, state).unwrap())]);
    let values = eval_comb(ir, m, &free.collect::<Vec<_>>()).unwrap();
    let output = ir.op_args(output)[0];
    let output = values.iter().find(|(v, _)| *v == output).unwrap();
    [reg_next(ir, register, &values).unwrap(), output.1.clone()]
}

/// The rule for the signals that a concurrent assignment waits for goes into the expressions of an
/// indexed name, but not into those in the prefix of a selected name (IEEE 1076-2008 10.2), so
/// `downto` refuses `rdata <= mem(i).data;`. With a signal for the element the rest is compared.
#[test]
fn the_recorded_memory_of_records_needs_a_signal_for_the_element_that_is_read() {
    let name = "records_arrays";
    let text = text("vhdl", name);
    let read = "rdata <= mem(to_integer(unsigned(raddr))).data;";
    let all = refused(&text, name);
    let want = "the process does not wait for raddr (DT0713) @ unsigned(raddr)";
    assert_eq!(all, [want]);
    let text = text
        .replace(
            read,
            "row <= mem(to_integer(unsigned(raddr))); rdata <= row.data;",
        )
        .replace(
            "signal mem : mem_t;",
            "signal mem : mem_t; signal row : entry_t;",
        );
    let found = run(name, &text);
    for reference in references("vhdl", name) {
        check(&reference, &found.ir, &[]);
    }
}

/// Both refuse the wait for a time, at the same place.
#[test]
fn the_recorded_wait_statement_is_refused() {
    let name = "error_wait_real";
    let text = text("vhdl", name);
    assert_eq!(
        refused(&text, name),
        ["the process waits for a time (DT0707) @ wait for 10 ns;"]
    );
    let recorded = recorded("vhdl", name);
    let faults = lower(&recorded, &LowerOptions::defaults(), None)
        .err()
        .unwrap();
    let codes: Vec<&str> = faults.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["RTL0302"]);
    let start = recorded.constructs[0].span.start as usize;
    assert!(text[start..].starts_with("wait for 10 ns;"));
}

/// The component stands for the recorded module in `SystemVerilog`, and here for the same registers
/// in VHDL.
#[test]
fn a_component_for_a_module_of_the_other_language_has_the_same_connections() {
    let name = "vhdl_top_sv_sub";
    let sub = "library ieee; use ieee.std_logic_1164.all;
        entity ff_async_reset is port (clk, rst_n, en : in std_logic;
          d : in std_logic_vector(7 downto 0); q, q_neg : out std_logic_vector(7 downto 0)); end;
        architecture rtl of ff_async_reset is begin
          process (clk, rst_n) begin
            if rst_n = '0' then q <= x\"00\";
            elsif rising_edge(clk) then if en = '1' then q <= d; end if; end if;
          end process;
          process (clk, en) begin
            if en = '1' then q_neg <= x\"ff\"; elsif falling_edge(clk) then q_neg <= d; end if;
          end process;
        end;\n";
    let found = run(name, &format!("{sub}{}", text("mixed", name)));
    let vhdl = Fragment {
        lang: Lang::Vhdl,
        exchange: recorded("mixed", name),
    };
    let sv = of_frontend("exchange/ff_async_reset.json");
    let sv = Fragment {
        lang: Lang::Sv,
        exchange: exchange::read(sv.as_bytes()).unwrap(),
    };
    let joined = join(&[vhdl, sv], &[name.to_owned()]).unwrap();
    check(&lowered(&joined), &found.ir, &[]);
}

/// The encoding of an enumeration, and what has no effect on the logic (IEEE 1076-2008 10.3, 10.4,
/// 10.5.2.2, 11.5), at the place that the recording has.
#[test]
fn a_recorded_case_has_the_same_notes() {
    for (folder, name) in EQUAL.iter().chain(&[("vhdl", "fsm_enum")]) {
        let text = text(folder, name);
        let recorded = recorded(folder, name);
        let found = word(
            &[Source {
                library: "work",
                path: "case.vhd",
                text: &text,
            }],
            "work",
            name,
            Options::default(),
        )
        .unwrap();
        assert_eq!(found.findings, [], "{name}");
        let of = |kind: NoteKind| found.notes.iter().filter(move |n| n.kind == kind);
        let start = |d: &SlangDiag| d.span.unwrap().start as usize;
        let encodings: Vec<_> = of(NoteKind::Encoding)
            .map(|n| (n.range.start, &*n.message))
            .collect();
        let want = recorded.diags.iter().map(|d| (start(d), &*d.msg));
        assert_eq!(encodings, want.collect::<Vec<_>>(), "{name}");
        // The place of a delay is its assignment here and the value there.
        let ignored: Vec<_> = of(NoteKind::Ignored).collect();
        assert_eq!(ignored.len(), recorded.constructs.len(), "{name}");
        for (note, construct) in ignored.iter().zip(&recorded.constructs) {
            let start = construct.span.start as usize;
            assert!(note.range.contains(&start), "{name}: {note:?}");
        }
    }
}

/// A change of one op, name, clock or reset in a module is seen.
#[test]
fn the_comparison_sees_names_operators_clocks_and_resets() {
    let counter = of_frontend("vhdl_word/counter.word");
    let reference = parse(&counter);
    for (from, to, want) in [
        ("= add ", "= sub ", "counter: next cnt[1]"),
        ("input \"en\"", "input \"ena\"", "counter: port ena [0]"),
        ("\"cnt[3:0]\"", "\"cnt[4:1]\"", "counter: cnt[4]"),
        ("%0, %9 rst", "%8, %9 rst", "counter: clock cnt[0]"),
        ("async %8", "async %1", "counter: asynchronous reset cnt[0]"),
        ("%8, %3 :", "%8, %6 :", "counter: next cnt[0]"),
        ("\"q\" %10", "\"q\" %9", "counter: port q [0]"),
    ] {
        assert_eq!(counter.matches(from).count(), 1, "{from}");
        let all = difference(&reference, &parse(&counter.replace(from, to)));
        let is_seen = all.shape.contains(want) || all.differs.contains(want);
        assert!(is_seen, "{from}: {all:#?}");
    }
    // The same ports in another order.
    let swapped = counter
        .replace("\"clk\"", "\"x\"")
        .replace("\"en\"", "\"clk\"")
        .replace("\"x\"", "\"en\"");
    assert_ne!(interfaces(&reference), interfaces(&parse(&swapped)));
}
