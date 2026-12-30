#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! Elements that computed indices place, also in a concatenation (7.4.5, 11.4.12, 11.5.1), a
//! constant with x bits assigned to a concatenation (6.11.2), a `default` that no value takes
//! (12.5), `$clog2` of parameters (20.8.1), drive strengths (28.12) and interface ports on the top
//! module (25.5). The tables `tests/sim/<name>.txt` are values that a simulator printed; the values
//! with x bits are worked out by hand from the clause or the semantics page.

use sc_api::diag::Code;
use sc_equiv_model::codes::EQV0303;
use sc_equiv_model::ir::{Dir, Model, Op, SigId};
use sc_equiv_model::rules::{Mutation, Rules};
use sc_equiv_model::verify::{Limits, verify, verify_with};
use sc_equiv_rtl::codes::{EQV0101, EQV0122, EQV0134, EQV0157};

use crate::map_comb::run;
use crate::map_stream::{map_with, ok, table};

fn model(name: &str) -> Model {
    ok(name, &Rules::exact())
}

fn refused(name: &str, code: &Code, text: &str) {
    let d = map_with(name, &Rules::exact()).expect_err(name);
    assert_eq!(d[0].code(), code, "{name}: {d:?}");
    assert!(d[0].message.contains(text), "{name}: {}", d[0].message);
}

fn out(m: &Model, ins: &[(&str, &str)], name: &str) -> String {
    run(m, ins)
        .remove(name)
        .unwrap_or_else(|| panic!("no output {name}"))
}

// ---- elements that computed indices place ----

#[test]
fn parts_and_elements_that_computed_indices_place_match_the_simulator() {
    assert_eq!(table("comb_dyn_part", &Rules::exact()), Ok(192));
}

/// A part that is partly or wholly outside its member or element writes only the bits inside it
/// (11.5.1), and an element that does not exist is not written (7.4.5). Verilator writes such bits
/// to a position it wraps around to, so the values are worked out by hand.
#[test]
fn a_part_that_a_computed_base_puts_outside_its_element_writes_the_bits_inside() {
    let m = model("comb_dyn_part_edge");
    let get = |l: &str, o: &str, d: &str, name: &str| {
        let y = out(&m, &[("l", l), ("o", o), ("d", d)], name);
        let at: Vec<&str> = y
            .as_bytes()
            .chunks(if name == "y" { 12 } else { 8 })
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        at.join(" ")
    };
    // `w`, then `be`, of the elements 2, 1 and 0.
    let y = |l: &str, o: &str| get(l, o, "11011", "y");
    assert_eq!(y("00", "000"), "000000000000 000000000000 000010110001");
    assert_eq!(y("00", "011"), "000000000000 000000000000 110000001000");
    assert_eq!(y("00", "100"), "000000000000 000000000000 000000000000");
    assert_eq!(y("10", "010"), "101100000100 000000000000 000000000000");
    assert_eq!(y("11", "001"), "000000000000 000000000000 000000000000");
    let low = |l: &str, o: &str| get(l, o, "11011", "low");
    assert_eq!(low("01", "100"), "00011011 00000000");
    assert_eq!(low("01", "010"), "00000110 00000000");
    assert_eq!(low("00", "000"), "00000000 00000001");
    assert_eq!(low("00", "111"), "00000000 11011000");
}

/// An index that may be x merges every element it can name (semantics page).
#[test]
fn an_x_in_an_index_of_a_concatenation_merges_the_elements_it_can_name() {
    let m = model("comb_dyn_part");
    let init = "0".repeat(96);
    let cat = |l: &str| {
        let ins = [
            ("p", "001"),
            ("l", l),
            ("o", "000"),
            ("d", "10101011"),
            ("init", init.as_str()),
        ];
        out(&m, &ins, "cat")
    };
    // `ecc[3]` to `ecc[0]`, then `dat[3]` to `dat[0]`.
    assert_eq!(cat("01"), "00000000000010101000000000001100");
    assert_eq!(cat("0x"), "000000000000x0x0x0x0x0x000001100");
    assert_eq!(cat("x1"), "x0x0x0000000x0x0x000000000001100");
}

#[test]
fn a_clocked_concatenation_reads_its_indices_before_the_edge() {
    let m = model("comb_dyn_concat_ff");
    let steps: [&[(&str, &str)]; 3] = [
        &[("a", "00"), ("d", "100101")],
        &[("a", "00"), ("d", "011001")],
        &[("a", "00"), ("d", "000000")],
    ];
    let got = crate::map_ff::run_with(&m, "clk", &steps, &Rules::exact());
    // Every register starts at 1 here: element `i ^ a` = 3 takes 0101, then element 2 1001.
    assert_eq!(got[1]["i"], "10");
    assert_eq!(got[1]["m"], "0101111111111111");
    assert_eq!(got[2]["i"], "01");
    assert_eq!(got[2]["m"], "0101100111111111");
}

#[test]
fn operands_of_a_concatenation_whose_order_decides_are_refused() {
    refused("comb_dyn_concat_two", &EQV0101, "can name the same bits");
    // Also where the index is a constant before the assignment.
    for name in ["comb_dyn_concat_index", "comb_dyn_concat_known"] {
        let why = "an index reads `i`, which the same concatenation writes";
        refused(name, &EQV0101, why);
    }
}

// ---- constants with x bits ----

#[test]
fn a_two_state_part_of_a_concatenation_takes_0_for_an_x_bit_of_a_constant() {
    let m = model("two_state_concat");
    let steps: [&[(&str, &str)]; 2] = [&[("s", "10")], &[("s", "10")]];
    let got = &crate::map_ff::run_with(&m, "clk", &steps, &Rules::exact())[1];
    for (o, want) in [
        ("a2", "1000"),
        ("a4", "x01x"),
        ("b2", "0010"),
        ("b4", "1x0x"),
        ("c2", "1000"),
        ("c3", "0010"),
        ("e2", "1000"),
        ("e4", "x01x"),
        // Computed: the x stays.
        ("f2", "100x"),
        ("f4", "x01x"),
        ("g2", "0000001000000000"),
        ("g4", "1x0x"),
        // `{h4[3], h2[3:1], h4[2:0], h2[0]}`.
        ("h4", "1x01"),
        ("h2", "0000"),
        ("t2", "00000000"),
        ("t4", "11111111"),
    ] {
        assert_eq!(got[o], want, "{o}");
    }
}

// ---- a default that no value takes ----

#[test]
fn a_default_that_no_value_of_the_selector_takes_is_no_latch() {
    assert_eq!(table("comb_case_full_default", &Rules::exact()), Ok(64));
    let m = model("comb_case_full_default");
    // An x bit of the selector merges the items it can take, never the default.
    let ins = [("t", "1x"), ("d", "00000000")];
    assert_eq!(out(&m, &ins, "z"), "1001");
    let ins = [("t", "x1"), ("d", "10010000")];
    assert_eq!(out(&m, &ins, "z"), "1001");
}

/// Items wider than the selector: its extension adds no value, by zeros or by copies of the sign, and
/// neither does a constant bit or a bit that is read twice (12.5, 11.6.1).
#[test]
fn items_for_each_value_of_a_narrower_selector_are_a_full_case() {
    let name = "comb_case_wide_selector";
    assert_eq!(table(name, &Rules::exact()), Ok(128));
    // An x bit of the selector merges the items it can take and nothing else.
    let m = model(name);
    let ins = [("s", "x1x"), ("t", "xx"), ("d", "10010000")];
    assert_eq!(out(&m, &ins, "y"), "x00x");
    let ins = [("s", "11x"), ("t", "1x"), ("d", "10011001")];
    assert_eq!(out(&m, &ins, "y"), "1001");
    assert_eq!(out(&m, &ins, "z"), "1001");
    assert_eq!(out(&m, &ins, "w"), "1001");
}

/// `-1` is 32'hffffffff, which the zero extension of the selector is never, so 3 has no item.
#[test]
fn an_item_that_the_extended_selector_never_is_covers_nothing() {
    refused("comb_case_wide_open", &EQV0122, "`y` on some paths only");
}

/// The seeded fault takes the item `-1` for the value 3 of the selector: no latch is seen.
#[test]
fn mutation_cover_ignores_extension_is_caught() {
    let rules = Rules::mutated(Mutation::CoverIgnoresExtension);
    assert!(map_with("comb_case_wide_open", &rules).is_ok());
}

/// The selects of a parameter are constants: the x and z bits are wildcards of `inside`, `==?` and
/// `casez` (11.4.13, 11.4.6, 12.5.1). The `x` of `P[0]` is none for `casez`, which `z` does not read.
#[test]
fn a_select_of_a_parameter_is_a_pattern() {
    assert_eq!(table("expr_inside_param", &Rules::exact()), Ok(16));
    let m = model("expr_inside_param");
    // An x bit of the left side is not read at a wildcard; elsewhere the match is x, or 0 where
    // another bit differs.
    assert_eq!(out(&m, &[("a", "1x0x")], "y"), "10x");
    assert_eq!(out(&m, &[("a", "1xxx")], "y"), "x0x");
}

#[test]
fn mutation_parameter_x_reads_zero_is_caught() {
    let rules = Rules::mutated(Mutation::ParameterXReadsZero);
    let e = table("expr_inside_param", &rules).unwrap_err();
    assert!(e.starts_with("y is"), "{e}");
}

/// The operand that no value takes holds what the text has in its dead default, where that assigns all
/// that the items assign, and else the last item. No value of the selector shows it, an x bit included:
/// arms that agree give their value, and the x of the dead default of `z` is not in it.
#[test]
fn a_dead_default_is_the_operand_that_no_value_takes() {
    let m = model("comb_case_full_default");
    let nodes = &m.modules[m.top.index()].nodes;
    let selects = nodes.iter().filter(|n| matches!(n.op, Op::Select { .. }));
    // For each select whether the default operand is the last item, and its constant.
    let mut found: Vec<(bool, Option<String>)> = Vec::new();
    for n in selects {
        let [.., last, default] = n.args[..] else {
            panic!("{n:?}")
        };
        let of = nodes.iter().find(|n| n.out == default).map(|n| &n.op);
        let constant = match of {
            Some(Op::Const(bits)) => Some(bits.to_string()),
            _ => None,
        };
        found.push((last == default, constant));
    }
    found.sort();
    let is = |last: bool, c: &str| {
        found
            .iter()
            .any(|(l, k)| *l == last && k.as_deref() == Some(c))
    };
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        is(false, "4'bxxxx"),
        "`z = 'x` is what the text has: {found:?}"
    );
    assert!(is(true, "4'b0111"), "`y`: an empty default: {found:?}");
    assert!(is(true, "4'b0000"), "`w`: an empty default: {found:?}");

    let z = |t: &str, d: &str| out(&m, &[("t", t), ("d", d)], "z");
    assert_eq!(z("0x", "01100110"), "0110", "the arms agree");
    assert_eq!(z("xx", "10011001"), "1001", "all arms agree");
    assert_eq!(z("xx", "11111111"), "1xx1", "the arms differ in two bits");
    let w = |s: &str, d: &str| out(&m, &[("u", "0"), ("s", s), ("d", d)], "w");
    assert_eq!(
        w("x", "00000000"),
        "0000",
        "an empty default and arms that agree"
    );
}

/// The same where the default assigns nothing: the variable has the value from before the case there, and
/// only without one the last item stands in.
#[test]
fn an_empty_dead_default_has_the_value_from_before_the_case() {
    let m = model("comb_case_dead_default");
    let nodes = &m.modules[m.top.index()].nodes;
    let op = |s: SigId| nodes.iter().find(|n| n.out == s).map(|n| &n.op);
    // For each select its default operand: a constant, or whether it is the last item.
    let mut found = Vec::new();
    for n in nodes.iter().filter(|n| matches!(n.op, Op::Select { .. })) {
        let [.., last, default] = n.args[..] else {
            panic!("{n:?}")
        };
        found.push(match op(default) {
            Some(Op::Const(bits)) => bits.to_string(),
            _ if default == last => "last item".to_owned(),
            other => format!("{other:?}"),
        });
    }
    found.sort();
    assert_eq!(found, ["4'b0101", "4'b0110", "last item"]);
    // No value of the selector shows it, an x bit included.
    for name in ["a", "b", "c"] {
        let y = |s: &str| out(&m, &[("s", s), ("d", "0011")], name);
        assert_eq!([y("0"), y("1"), y("x")], ["0011", "1100", "xxxx"], "{name}");
    }
}

#[test]
fn a_checked_case_on_a_constant_runs_its_one_item() {
    let m = model("comb_case_const_checked");
    let got = run(&m, &[("a", "0110")]);
    assert_eq!(got["y"], "1010");
    assert_eq!(got["z"], "1001");
    assert_eq!(got["w"], "xxxx", "two items of a unique case match");
    assert_eq!(got["v"], "0110");
    // No dead item leaves a node: the only adder is the one of `pick(4, a)`.
    let nodes = &m.modules[m.top.index()].nodes;
    let adders = nodes.iter().filter(|n| matches!(n.op, Op::Add)).count();
    assert_eq!(adders, 1);
}

#[test]
fn a_default_that_one_value_takes_stays_a_latch() {
    refused("comb_case_open_default", &EQV0122, "`y`");
}

// ---- $clog2 ----

#[test]
fn clog2_of_an_expression_of_parameters_is_its_constant() {
    assert_eq!(table("expr_clog2_const", &Rules::exact()), Ok(128));
}

/// `$bits` in the condition of a loop, which slang does not evaluate, is the width of the type
/// (20.6.2).
#[test]
fn bits_that_slang_did_not_evaluate_is_the_width_of_the_type() {
    assert_eq!(table("comb_bits_loop", &Rules::exact()), Ok(512));
}

/// A function of the type of its argument reads no value (20.6.2, 20.7), so the variable that the block
/// assigns is not read early.
#[test]
fn a_type_query_of_the_assigned_variable_is_no_read() {
    assert_eq!(table("comb_bits_early", &Rules::exact()), Ok(32));
}

#[test]
fn mutation_type_query_reads_value_is_caught() {
    let rules = Rules::mutated(Mutation::TypeQueryReadsValue);
    let d = map_with("comb_bits_early", &rules).expect_err("an early read");
    assert_eq!(d[0].code().as_str(), "EQV0147", "{d:?}");
}

/// A bit that every arm of an `if` or a `case` leaves alone does not depend on the choice (12.4, 12.5), so
/// a choice that reads such a bit of its own variable is no loop.
#[test]
fn a_choice_that_reads_a_bit_every_arm_keeps_is_no_loop() {
    assert_eq!(table("comb_kept_bits", &Rules::exact()), Ok(16));
}

#[test]
fn a_choice_that_changes_the_bit_it_reads_is_still_a_loop() {
    let m = map_with("comb_kept_bits_real", &Rules::exact()).unwrap();
    let d = verify(&m).expect_err("two loops");
    assert_eq!(d.len(), 2, "{d:#?}");
    assert!(d.iter().all(|x| *x.code() == EQV0303), "{d:#?}");
    for (x, name) in d.iter().zip(["resp[1]", "kind[1]"]) {
        assert!(x.message.contains(name), "{name}: {}", x.message);
    }
}

#[test]
fn mutation_bits_of_one_element_is_caught() {
    let e = table(
        "comb_bits_loop",
        &Rules::mutated(Mutation::BitsOfOneElement),
    )
    .unwrap_err();
    assert!(e.starts_with("y_"), "{e}");
}

#[test]
fn clog2_of_a_signal_is_refused() {
    refused("expr_clog2_signal", &EQV0157, "`$clog2`");
}

// ---- strengths ----

#[test]
fn the_strength_of_the_only_driver_of_a_net_decides_nothing() {
    assert_eq!(table("strength_single", &Rules::exact()), Ok(32));
    let m = model("strength_single");
    let g = |o: &str| out(&m, &[("d", "x0x1")], o);
    assert_eq!(g("a"), "x0x1");
    assert_eq!(g("c"), "x0x0");
    assert_eq!(g("e"), "x1x1");
}

#[test]
fn strengths_that_decide_are_refused() {
    refused("strength_two", &EQV0134, "`y`");
    refused("strength_port", &EQV0134, "a parent can drive too");
    refused("strength_highz", &EQV0134, "`highz0`");
}

// ---- size ----

/// The model of a loop holds the bits that its writes make, not the variable once for each
/// iteration: 2048 writes to 16384 bits. The loop check walks the bits of the cycle.
#[test]
fn a_loop_over_a_wide_variable_makes_a_small_model() {
    let m = model("loop_wide");
    let top = &m.modules[m.top.index()];
    let bits = |s: SigId| u64::from(top.sigs[s.index()].width);
    let total: u64 = top.nodes.iter().map(|n| bits(n.out)).sum();
    assert!(total < 240_000, "{total}");
    let limits = Limits {
        nodes: 240_000,
        ..Limits::default()
    };
    assert_eq!(verify_with(&m, limits).0, Ok(()));
    let mut en = "0".repeat(2045);
    en.push_str("101");
    let y = &crate::map_array::run_flat(&m, &[("en", &en), ("d", "00000110")])["y"];
    // y[0] = ~6 ^ 6, y[1] = 0 and y[2] = y[1] ^ 6.
    assert_eq!(&y[16384 - 32..], "00000000000001100000000011111111");
}

// ---- names of registers ----

/// A register that is some members of a packed struct variable has the names of those members, and
/// the bits of the vector as synthesis names them.
#[test]
fn registers_of_some_members_of_a_struct_variable_have_names() {
    let m = model("ff_struct_part");
    let regs = &m.modules[m.top.index()].regs;
    let mut names: Vec<(String, String)> = regs
        .iter()
        .map(|r| (r.name.to_string(), r.name.flat_bit(0).unwrap_or_default()))
        .collect();
    names.sort();
    let want = [
        ("flags_o[12:0].busy", "flags_o[4]"),
        (
            "flags_o[12:0].evt[1][2:0],flags_o[12:0].evt[0][2:0]",
            "flags_o[6]",
        ),
        ("flags_o[12:0].start", "flags_o[12]"),
        ("flags_o[12:0].sw[2:0]", "flags_o[0]"),
    ];
    assert_eq!(names, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
}

/// The same for an unpacked struct, with an array of structs in it.
#[test]
fn registers_of_some_members_of_an_unpacked_struct_have_names() {
    let m = model("ff_unpacked_part");
    let regs = &m.modules[m.top.index()].regs;
    let mut names: Vec<String> = regs.iter().map(|r| r.name.to_string()).collect();
    names.sort();
    let want = [
        "s.on.value",
        "s.regs[0].part.value[2:0]",
        "s.regs[1].part.value[2:0]",
    ];
    assert_eq!(names, want);
}

// ---- interface ports on the top module ----

#[test]
fn an_interface_port_on_the_top_module_is_one_port_for_each_member() {
    let m = model("hier_iface_top");
    let top = &m.modules[m.top.index()];
    let ports: Vec<String> = top
        .ports
        .iter()
        .map(|p| {
            let dir = if p.dir == Dir::In { "in" } else { "out" };
            format!("{dir} {}", p.name)
        })
        .collect();
    assert_eq!(
        ports,
        [
            "in clk",
            "in s.req[4:0]",
            "in s.tag[1:0][2:0]",
            "out s.rsp[3:0]",
            "out m.req[4:0]",
            "out m.tag[1:0][2:0]",
            "in m.rsp[3:0]",
            "in m.both[7:0]",
            "in v[1].req[4:0]",
            "in v[1].tag[1:0][2:0]",
            "out v[1].rsp[3:0]",
            "in v[0].req[4:0]",
            "in v[0].tag[1:0][2:0]",
            "out v[0].rsp[3:0]",
        ]
    );
    // The logic of the interface is outside: `m.both` is an input, not a copy of `m.req`.
    let steps: [&[(&str, &str)]; 2] = [
        &[
            ("s.req", "11010"),
            ("s.tag", "101011"),
            ("m.rsp", "0110"),
            ("m.both", "00001000"),
            ("v[1].req", "10010"),
            ("v[0].req", "00001"),
            ("v[0].tag", "110000"),
        ],
        &[],
    ];
    let got = crate::map_ff::run_with(&m, "clk", &steps, &Rules::exact());
    assert_eq!(got[0]["m.req"], "11011");
    assert_eq!(got[0]["m.tag"], "110011");
    assert_eq!(got[0]["v[0].rsp"], "1001");
    assert_eq!(got[0]["v[1].rsp"], "1101");
    assert_eq!(got[1]["s.rsp"], "1000");
}
