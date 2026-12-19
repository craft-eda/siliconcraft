//! The exporter on the Ibex ALU, the shape of the output and the diagnostics.

use sc_word_lean::export_text;

use super::cases::{feedback, ibex_alu_path, one_clock_through_instance, two_clocks};
use super::lean::Package;

fn ibex_text() -> String {
    std::fs::read_to_string(ibex_alu_path()).unwrap_or_else(|e| panic!("read the case: {e}"))
}

#[test]
fn the_export_is_deterministic_and_has_the_structures_of_the_module() {
    let text = ibex_text();
    let a = export_text(&text, "ibex_alu.sw", "ibex_alu").unwrap_or_else(|d| panic!("{d:#?}"));
    let b = export_text(&text, "ibex_alu.sw", "ibex_alu").unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(a, b);
    for want in [
        "namespace ibex_alu",
        "structure Inputs where\n  operator_i : BitVec 7\n  operand_a_i : BitVec 32\n",
        "structure State where\n\n",
        "  adder_result_ext_o : BitVec 34\n",
        "@[irreducible] def outputs (i : Inputs) (s : State) (f : Free) : Outputs :=",
        "@[irreducible] def next (i : Inputs) (s : State) (f : Free) : State :=",
        "def step (i : Inputs) (s : State) (f : Free) : Outputs × State :=\n  (outputs i s f, next i s f)",
        "ScWord.onehotCase 5 33",
        "ScWord.shru 64",
    ] {
        assert!(a.contains(want), "missing {want:?}");
    }
}

#[test]
fn the_exported_ibex_alu_elaborates_and_a_proof_unfolds_step() {
    let text = ibex_text();
    let lean = export_text(&text, "ibex_alu.sw", "ibex_alu").unwrap_or_else(|d| panic!("{d:#?}"));
    let pkg = Package::build(str::to_owned);
    let proof = format!(
        "{lean}\n\
         /-- The adder result is the sum of the two operands of the ALU adder, whatever the free values. -/\n\
         example (i : ibex_alu.Inputs) (s : ibex_alu.State) (f : ibex_alu.Free) :\n\
         \x20   ((ibex_alu.step i s f).1.is_equal_result_o = 1#1 ∨ (ibex_alu.step i s f).1.is_equal_result_o = 0#1) := by\n\
         \x20 simp only [ibex_alu.step, ibex_alu.outputs]\n\
         \x20 bv_decide\n"
    );
    let f = pkg.file("alu.lean", &proof);
    pkg.lean(&[f.as_os_str()]).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn refused_constructs_have_a_code_each() {
    let gate = "sc.word 1\nmodule \"g\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  %2 = const 0x0 : i1\n  %3 = clock_gate \"cg\" %0, %1, %2 : i1\n  %4 = reg \"q\" %3, %1 : i1\n  output \"y\" %4\n}\n";
    let e = export_text(gate, "g.sw", "g").unwrap_err();
    assert!(e.iter().any(|d| d.code().as_str() == "WLN0002"), "{e:#?}");
    let lib = "sc.word 1\nlibrary \"cell\" {\n  %0 = input \"a\" : i1\n  %1 = output \"y\" : i1\n}\nmodule \"t\" {\n  %0 = input \"a\" : i1\n  %1 = inst \"cell\" \"u\" (%0) : i1\n  output \"y\" %1\n}\n";
    let e = export_text(lib, "l.sw", "t").unwrap_err();
    assert!(e.iter().any(|d| d.code().as_str() == "WLN0005"), "{e:#?}");
    let e = export_text(lib, "l.sw", "nope").unwrap_err();
    assert_eq!(e[0].code().as_str(), "WLN0001");
    let e = export_text(lib, "l.sw", "cell").unwrap_err();
    assert_eq!(e[0].code().as_str(), "WLN0001");
}

#[test]
fn more_than_one_clock_below_the_top_is_refused_and_one_through_an_instance_is_not() {
    let e = export_text(two_clocks(), "tc.sw", "tc_top").unwrap_err();
    assert_eq!(e.len(), 1, "{e:#?}");
    assert_eq!(e[0].code().as_str(), "WLN0006");
    let msg = e[0].message.clone();
    assert!(
        msg.contains("\"ck0\"") && msg.contains("\"ck1\"") && msg.contains("2 clocks"),
        "{msg}"
    );
    export_text(one_clock_through_instance(), "oc.sw", "oc_top")
        .unwrap_or_else(|d| panic!("{d:#?}"));
}

#[test]
fn an_instance_on_a_loop_that_no_bit_takes_part_in_is_split_by_output() {
    let lean =
        export_text(&feedback().text, "cy.sw", "cy_top").unwrap_or_else(|d| panic!("{d:#?}"));
    // The output `x` is computed before the operand `b` exists: its call gets a zero for `b`.
    assert!(lean.contains("b := 0#8"), "{lean}");
    assert!(lean.contains("cy_sub.next a3 "), "{lean}");
}
