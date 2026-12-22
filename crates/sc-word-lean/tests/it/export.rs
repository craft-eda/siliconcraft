//! The exporter on the Ibex ALU, the shape of the output and the diagnostics.

use sc_word_lean::export_text;

use super::cases::{
    feedback, hierarchy2, ibex_alu_path, one_clock_through_instance, two_clocks, weird_names,
};
use super::lean::Package;

fn ibex_text() -> String {
    std::fs::read_to_string(ibex_alu_path()).unwrap_or_else(|e| panic!("read the case: {e}"))
}

#[test]
fn the_export_is_deterministic_and_has_the_structures_of_the_module() {
    let text = ibex_text();
    let a = export_text(&text, "ibex_alu.sw", "ibex_alu")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0;
    let b = export_text(&text, "ibex_alu.sw", "ibex_alu")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0;
    assert_eq!(a, b);
    for want in [
        "namespace «ibex_alu»",
        "structure Inputs where\n  «operator_i» : _root_.BitVec 7\n  «operand_a_i» : _root_.BitVec 32\n",
        "structure State where\n\n",
        "  «adder_result_ext_o» : _root_.BitVec 34\n",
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
    let lean = export_text(&text, "ibex_alu.sw", "ibex_alu")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0;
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
    let lean = export_text(&feedback().text, "cy.sw", "cy_top")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0;
    // The output `x` is computed before the operand `b` exists: its call gets a zero for `b`.
    assert!(lean.contains("«b» := 0#8"), "{lean}");
    assert!(lean.contains("_root_.«cy_sub».next a'3 "), "{lean}");
}

#[test]
fn the_export_is_the_same_text_at_one_thread_and_at_many() {
    let jobs = [
        (
            std::fs::read_to_string(ibex_alu_path()).unwrap_or_default(),
            "ibex_alu".to_owned(),
        ),
        (hierarchy2().text, "h2_top".to_owned()),
        (feedback().text, "cy_top".to_owned()),
        (weird_names().text, "m0".to_owned()),
    ];
    let run = |threads: usize| -> Vec<String> {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap_or_else(|e| panic!("pool: {e}"));
        pool.install(|| {
            jobs.iter()
                .map(|(text, top)| {
                    export_text(text, "j.sw", top)
                        .unwrap_or_else(|d| panic!("{d:#?}"))
                        .0
                })
                .collect()
        })
    };
    let one = run(1);
    assert!(one.iter().all(|t| !t.is_empty()));
    for threads in [2, 8] {
        assert!(one == run(threads), "the text differs at {threads} threads");
    }
}

/// Every name of a design that Lean reads as syntax, that the export generates or that a local of
/// a function is called: as the top, the file elaborates and a proof unfolds `step`.
#[test]
fn a_top_with_the_name_of_a_keyword_or_a_generated_name_elaborates() {
    let text = weird_names().text;
    let pkg = Package::build(str::to_owned);
    for top in ["m0", "for", "Inputs", "s", "a3", "mk"] {
        let (lean, _) = export_text(&text, "w.sw", top).unwrap_or_else(|d| panic!("{top}: {d:#?}"));
        let proof = format!(
            "{lean}\n\
             example (x : _root_.«{top}».Inputs) (y : _root_.«{top}».State) (z : _root_.«{top}».Free) :\n\
             \x20   _root_.«{top}».step x y z = (_root_.«{top}».outputs x y z, _root_.«{top}».next x y z) := by\n\
             \x20 simp only [_root_.«{top}».step]\n"
        );
        let f = pkg.file(&format!("w_{top}.lean"), &proof);
        pkg.lean(&[f.as_os_str()])
            .unwrap_or_else(|e| panic!("top {top}:\n{e}"));
    }
}
