use std::fmt::Write as _;

use craft_aiger::Aig;
use craft_api::coverage::Support;
use proptest::prelude::*;

use crate::codes::{
    BLF0001, BLF0002, BLF0003, BLF0004, BLF0005, BLF0006, BLF0007, BLF0008, BLF0009, BLF0011,
    BLF0012, BLF0013, BLF0014, BLF0015, BLF0101, BLF0102,
};
use crate::constructs::{IGNORED, KISS, UNSUPPORTED};
use crate::{CONSTRUCTS, Model, read, to_aig};

fn model(text: &str) -> Model {
    read(text.as_bytes(), "t.blif").expect("reads").0.model
}

fn fail(text: &str) -> craft_api::diag::Diagnostic {
    let ds = read(text.as_bytes(), "t.blif").expect_err("must fail");
    assert_eq!(ds.len(), 1);
    ds.into_iter().next().unwrap()
}

fn eval(aig: &Aig, ins: &[bool]) -> Vec<bool> {
    let mut v = vec![false; aig.max_var as usize + 1];
    for (i, &l) in aig.inputs.iter().enumerate() {
        v[(l >> 1) as usize] = ins[i];
    }
    let get = |v: &[bool], l: u32| v[(l >> 1) as usize] ^ (l & 1 == 1);
    for a in &aig.ands {
        v[(a.lhs >> 1) as usize] = get(&v, a.rhs0) && get(&v, a.rhs1);
    }
    aig.outputs.iter().map(|&l| get(&v, l)).collect()
}

fn names_of(m: &Model, s: &[u32]) -> Vec<String> {
    s.iter().map(|&i| m.signals[i as usize].clone()).collect()
}

#[test]
fn the_example_of_the_reference_reads() {
    let m = model(".model simple\n.inputs a b\n.outputs c\n.names a b c # comment\n11 1\n.end\n");
    assert_eq!(m.name, "simple");
    assert_eq!(names_of(&m, &m.inputs), ["a", "b"]);
    assert_eq!(names_of(&m, &m.outputs), ["c"]);
    assert_eq!(m.nodes.len(), 1);
    assert_eq!(m.nodes[0].rows, 1);
    assert_eq!(m.nodes[0].row(0), [1, 1]);
    assert!(!m.nodes[0].off_set);
    assert_eq!(m.nodes[0].truth_table(), Some(0b1000));
}

#[test]
fn model_end_and_inputs_are_optional_and_lines_join() {
    let m = model(".names a b \\\nc\n11 1\n");
    assert_eq!(m.name, "");
    assert_eq!(names_of(&m, &m.nodes[0].ins.clone()), ["a", "b"]);
    assert_eq!(m.signals[m.nodes[0].out as usize], "c");
    let m = model(".inputs a\n.inputs b c\n.outputs x\n.outputs y\n");
    assert_eq!(names_of(&m, &m.inputs), ["a", "b", "c"]);
    assert_eq!(names_of(&m, &m.outputs), ["x", "y"]);
}

#[test]
fn the_sample_gate_of_the_reference_has_the_sum_of_products_of_the_reference() {
    // v13.15 = (v3 u78') + (v6 u78) + (v3' j u78) is the text's translation of its own gate
    // over (v3 v6 j u78): `1--0 1`, `-1-1 1`, `0-11 1`.
    let m = model(".names v3 v6 j u78 v13.15\n1--0 1\n-1-1 1\n0-11 1\n");
    let n = &m.nodes[0];
    assert_eq!(n.rows, 3);
    let tt = n.truth_table().unwrap();
    for idx in 0..16u64 {
        let (v3, v6, j, u78) = (idx & 1 == 1, idx & 2 != 0, idx & 4 != 0, idx & 8 != 0);
        let want = (v3 && !u78) || (v6 && u78) || (!v3 && j && u78);
        assert_eq!((tt >> idx) & 1 == 1, want, "row {idx}");
    }
}

#[test]
fn off_set_and_constant_covers() {
    let m = model(".names a b y\n11 0\n.names z\n.names o\n1\n.names p\n0\n");
    assert!(m.nodes[0].off_set);
    assert_eq!(m.nodes[0].truth_table(), Some(0b0111));
    assert_eq!(m.nodes[1].rows, 0);
    assert_eq!(m.nodes[1].truth_table(), Some(0));
    assert_eq!(m.nodes[2].rows, 1);
    assert_eq!(m.nodes[2].truth_table(), Some(1));
    assert!(m.nodes[3].off_set);
    assert_eq!(m.nodes[3].truth_table(), Some(0));
}

#[test]
fn a_latch_is_read_with_its_type_control_and_initial_value() {
    let m = model(
        ".inputs d\n.outputs q\n.clock c\n.latch d q re c 0\n.latch q r\n.latch r s fe NIL 1\n",
    );
    assert_eq!(m.latches.len(), 3);
    assert_eq!(m.latches[0].kind, crate::LatchKind::RisingEdge);
    assert_eq!(m.signals[m.latches[0].control.unwrap() as usize], "c");
    assert_eq!(m.latches[0].init, 0);
    assert_eq!(m.latches[1].kind, crate::LatchKind::Unspecified);
    assert_eq!(m.latches[1].control, None);
    assert_eq!(m.latches[1].init, 3);
    assert_eq!(m.latches[2].kind, crate::LatchKind::FallingEdge);
    assert_eq!(m.latches[2].control, None);
    assert_eq!(m.latches[2].init, 1);
}

#[test]
fn ignored_constructs_are_noted_once_each_with_their_count() {
    let text = ".model top\n.id a 0\n.id b 1\n.inputs a\n.outputs b\n.default_arrival 0 0\n\
                .names a b\n1 1\n.cycle 10\n.end\n.id c 2\n";
    let (b, notes) = read(text.as_bytes(), "t.blif").unwrap();
    assert_eq!(b.model.nodes.len(), 1);
    let got: Vec<(String, String)> = notes
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect();
    assert_eq!(
        got,
        [
            ("BLF0101", "ignored `.cycle` in `clock constraint` (1 time)"),
            (
                "BLF0101",
                "ignored `.default_arrival` in `extension` (1 time)"
            ),
            ("BLF0101", "ignored `.id` in `extension` (3 times)"),
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    assert_eq!(*notes[0].code(), BLF0101);
}

#[test]
fn an_exdc_network_and_a_kiss_block_are_skipped_with_what_is_inside() {
    let text = ".model m\n.inputs x y\n.outputs j\n.names x y j\n11 1\n.start_kiss\n.i 2\n.o 1\n\
                00 s0 s0 0\n.end_kiss\n.latch_order\n.exdc\n.names x j\n1 1\n.end\n";
    let (b, notes) = read(text.as_bytes(), "t.blif").unwrap();
    assert_eq!(b.model.nodes.len(), 1);
    assert_eq!(b.model.signals, ["x", "y", "j"]);
    let msgs: Vec<&str> = notes.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        msgs,
        [
            "ignored `.end_kiss` in `fsm description` (1 time)",
            "ignored `.exdc` in `external don't care` (1 time)",
            "ignored `.latch_order` in `fsm description` (1 time)",
            "ignored `.start_kiss` in `fsm description` (1 time)",
        ]
    );
}

#[test]
fn models_after_the_first_are_skipped_with_a_note() {
    let text =
        ".model a\n.inputs x\n.outputs y\n.names x y\n1 1\n.end\n.model b\n.names q r\n1 1\n.end\n";
    let (b, notes) = read(text.as_bytes(), "t.blif").unwrap();
    assert_eq!(b.model.name, "a");
    assert_eq!(b.model.nodes.len(), 1);
    assert_eq!(notes.len(), 1);
    assert_eq!(*notes[0].code(), BLF0102);
    assert_eq!(notes[0].message, "1 time after the first model skipped");
}

#[test]
fn every_unsupported_command_is_blf0002_and_names_the_command() {
    for (cmd, ctx) in UNSUPPORTED {
        let d = fail(&format!(".model m\n{cmd} x a=b\n"));
        assert_eq!(*d.code(), BLF0002, "{cmd}");
        assert!(
            d.message.contains(cmd) && d.message.contains(ctx),
            "{}",
            d.message
        );
    }
}

#[test]
fn an_unknown_command_is_blf0003_with_the_word() {
    let d = fail(".model m\n.frobnicate a b\n");
    assert_eq!(*d.code(), BLF0003);
    assert_eq!(d.message, "unknown command `.frobnicate`");
    let d = fail(".model m\n.i 3\n");
    assert_eq!(*d.code(), BLF0003);
    assert!(d.message.contains("`.start_kiss` block"), "{}", d.message);
}

#[test]
fn malformed_lines_have_their_own_codes_and_spans() {
    let d = fail(".names\n");
    assert_eq!(*d.code(), BLF0004);
    let d = fail(".model a b c\n");
    assert_eq!(*d.code(), BLF0004);
    let d = fail(".names a b y\n1 1\n");
    assert_eq!(*d.code(), BLF0005);
    assert!(
        d.message.contains("`1` is 1 wide") && d.message.contains("2 inputs"),
        "{}",
        d.message
    );
    let d = fail(".names a y\n2 1\n");
    assert_eq!(*d.code(), BLF0005);
    assert!(d.message.contains("character other than"), "{}", d.message);
    let d = fail(".names a y\n1 x\n");
    assert_eq!(*d.code(), BLF0005);
    assert!(d.message.contains("`x` is not 0 or 1"), "{}", d.message);
    let d = fail(".names a y\n1\n");
    assert_eq!(*d.code(), BLF0005);
    let d = fail(".names a y\n1 1\n0 0\n");
    assert_eq!(*d.code(), BLF0006);
    let d = fail("11 1\n");
    assert_eq!(*d.code(), BLF0015);
    // The span is the byte range of the line.
    let d = fail(".names a y\n1 1\n0 0\n");
    let craft_api::diag::Location::Span { start, end, .. } = d.locations[0].clone() else {
        panic!("no span");
    };
    assert_eq!((start, end), (15, 18));
    for bad in [
        ".latch a\n",
        ".latch a b c d e f\n",
        ".latch a b xx c 0\n",
        ".latch a b re c 7\n",
    ] {
        let d = fail(bad);
        assert_eq!(*d.code(), BLF0008, "{bad}");
    }
    let d = fail(".names a y \\\n");
    assert_eq!(*d.code(), BLF0009);
}

#[test]
fn a_command_after_end_and_a_signal_with_two_drivers_are_errors() {
    let d = fail(".model m\n.inputs a\n.end\n.names a b\n1 1\n");
    assert_eq!(*d.code(), BLF0014);
    assert!(d.message.contains("`.names`"), "{}", d.message);
    let d = fail(".model m\n.inputs a\n.end\n1 1\n");
    assert_eq!(*d.code(), BLF0014);
    let d = fail(".inputs a\n.names b a\n1 1\n");
    assert_eq!(*d.code(), BLF0007);
    assert!(d.message.contains("`a`"), "{}", d.message);
    let d = fail(".names a y\n1 1\n.names b y\n1 1\n");
    assert_eq!(*d.code(), BLF0007);
}

#[test]
fn input_that_is_not_utf8_is_blf0001_at_the_byte() {
    let ds = read(b".model \xff\n", "t.blif").unwrap_err();
    assert_eq!(*ds[0].code(), BLF0001);
    assert!(ds[0].message.ends_with("at byte 7"), "{}", ds[0].message);
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "the inputs and outputs of the test circuit"
)]
fn the_aig_of_a_model_computes_its_covers() {
    let text = ".inputs a b c\n.outputs x y z k0 k1 w\n\
                .names a b t\n11 1\n\
                .names t c x\n1- 1\n-1 1\n\
                .names a b y\n10 0\n01 0\n\
                .names a z\n0 1\n\
                .names k0\n\
                .names k1\n1\n\
                .names x y c w\n11- 1\n0-1 1\n";
    let m = model(text);
    let aig = to_aig(&m).unwrap();
    assert_eq!(aig.inputs.len(), 3);
    assert_eq!(aig.outputs.len(), 6);
    for idx in 0..8u32 {
        let (a, b, c) = (idx & 1 == 1, idx & 2 != 0, idx & 4 != 0);
        let x = (a && b) || c;
        let y = a == b;
        let z = !a;
        let w = (x && y) || (!x && c);
        assert_eq!(
            eval(&aig, &[a, b, c]),
            [x, y, z, false, true, w],
            "input {idx}"
        );
    }
    assert_eq!(aig.symbols.len(), 9);
    assert_eq!(aig.symbols[0].name, "a");
    assert!(aig.is_binary_order());
    // The same gate twice is one AND.
    let m = model(".inputs a b\n.outputs x y\n.names a b x\n11 1\n.names b a y\n11 1\n");
    assert_eq!(to_aig(&m).unwrap().ands.len(), 1);
}

#[test]
fn a_node_order_that_reads_before_it_is_defined_converts() {
    let m = model(".inputs a\n.outputs y\n.names t y\n0 1\n.names a t\n1 1\n");
    let aig = to_aig(&m).unwrap();
    assert_eq!(eval(&aig, &[true]), [false]);
    assert_eq!(eval(&aig, &[false]), [true]);
}

#[test]
fn conversion_errors_name_the_signal() {
    let d = to_aig(&model(".inputs a\n.outputs y\n.names a q y\n11 1\n")).unwrap_err();
    assert_eq!(*d.code(), BLF0011);
    assert!(d.message.contains("`q`"), "{}", d.message);
    let d = to_aig(&model(".inputs a\n.outputs y\n")).unwrap_err();
    assert_eq!(*d.code(), BLF0011);
    assert!(d.message.contains("output `y`"), "{}", d.message);
    let d = to_aig(&model(
        ".inputs a\n.outputs y\n.names a q y\n11 1\n.names y q\n1 1\n",
    ))
    .unwrap_err();
    assert_eq!(*d.code(), BLF0012);
    assert!(d.message.starts_with("2 nodes"), "{}", d.message);
    let d = to_aig(&model(".inputs d\n.outputs q\n.latch d q\n")).unwrap_err();
    assert_eq!(*d.code(), BLF0013);
}

#[test]
fn a_chain_of_a_hundred_thousand_nodes_converts_without_recursion() {
    let mut text = String::from(".inputs a\n.outputs y\n");
    let n = 100_000;
    for i in 0..n {
        let src = if i == 0 {
            "a".to_owned()
        } else {
            format!("n{}", i - 1)
        };
        let dst = if i == n - 1 {
            "y".to_owned()
        } else {
            format!("n{i}")
        };
        let _ = write!(text, ".names {src} {dst}\n0 1\n");
    }
    let aig = to_aig(&model(&text)).unwrap();
    assert_eq!(aig.ands.len(), 0);
    assert_eq!(eval(&aig, &[true]), [true ^ (n % 2 == 1)]);
}

#[test]
fn the_table_has_a_row_for_every_command_the_reader_skips_or_refuses() {
    for (name, ctx) in IGNORED {
        let row = CONSTRUCTS
            .iter()
            .find(|c| c.name == *name && c.context == *ctx)
            .unwrap_or_else(|| panic!("no row for {name} in {ctx}"));
        assert_eq!(row.support, Support::Ignored, "{name}");
    }
    for (name, ctx) in UNSUPPORTED {
        let row = CONSTRUCTS
            .iter()
            .find(|c| c.name == *name && c.context == *ctx)
            .unwrap_or_else(|| panic!("no row for {name} in {ctx}"));
        assert_eq!(row.support, Support::Error, "{name}");
    }
    for name in KISS {
        assert!(
            CONSTRUCTS
                .iter()
                .any(|c| c.name == *name && c.context == "fsm description")
        );
    }
    // Every ignored row of the table is a command the reader skips (or the block it is in).
    for c in CONSTRUCTS.iter().filter(|c| c.support == Support::Ignored) {
        let known = IGNORED.iter().any(|(n, _)| *n == c.name)
            || KISS.contains(&c.name)
            || c.name == "further models";
        assert!(
            known,
            "{} is ignored in the table and not in the reader",
            c.name
        );
    }
}

proptest! {
    #[test]
    fn no_input_makes_the_reader_or_the_conversion_panic(
        data in proptest::collection::vec(any::<u8>(), 0..300)
    ) {
        if let Ok((b, _)) = read(&data, "x") {
            let _ = to_aig(&b.model);
        }
    }

    #[test]
    fn random_lines_of_the_grammar_never_panic(
        lines in proptest::collection::vec(
            prop_oneof![
                "[.](names|latch|model|inputs|outputs|end|exdc|id|subckt|bogus)( [ab01-]{1,3}){0,5}",
                "[01-]{0,4}( [01x])?",
                "# [a-z]{0,5}",
                "[a-z]{1,3} \\\\",
            ],
            0..12,
        )
    ) {
        let text = lines.join("\n");
        if let Ok((b, _)) = read(text.as_bytes(), "x") {
            let _ = to_aig(&b.model);
        }
    }
}
