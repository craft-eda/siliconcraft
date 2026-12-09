//! The output of `repair_design` is the same at any thread count: cases of the pass tests run at
//! one and at four threads and print the same netlist, placement and notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use sc_api::knob::{KnobDef, KnobValue, Knobs as _};
use sc_db::Db;
use sc_kernel::Ctx;
use sc_libbuild::netlist_text::NetlistText;
use sc_opt::RepairDesign;
use sc_pass::{NoCheck, run_pass};

use crate::netlist_host::print_at;

/// The `RUN:` line, the netlist text and the directory of the case file `name` of
/// `tests/passes/repair_design/`.
fn case(name: &str) -> (String, String, std::path::PathBuf) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_design");
    let text = std::fs::read_to_string(dir.join(name)).unwrap();
    let run = text
        .lines()
        .find_map(|l| l.strip_prefix("# RUN: "))
        .unwrap()
        .to_owned();
    let mut input = text
        .lines()
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n");
    input.push('\n');
    (run, input, dir)
}

fn same_at_one_and_four(name: &str, repaired: &str) {
    let (run, input, dir) = case(name);
    let one = print_at(&format!("{run} threads=1"), &input, name, &dir);
    let four = print_at(&format!("{run} threads=4"), &input, name, &dir);
    assert!(one.contains(repaired), "{one}");
    assert_eq!(one, four);
}

#[test]
fn a_long_wire_is_repaired_the_same_at_one_and_four_threads() {
    same_at_one_and_four("a_long_wire_gets_repeaters.sn", "repaired 1 nets");
}

#[test]
fn fanout_regions_are_made_the_same_at_one_and_four_threads() {
    same_at_one_and_four(
        "a_fanout_over_the_limit_gets_region_repeaters.sn",
        "buffers, 0 resizes",
    );
}

#[test]
fn levels_with_a_resize_are_repaired_the_same_at_one_and_four_threads() {
    same_at_one_and_four(
        "a_violating_input_slew_is_clamped_for_its_driver.sn",
        "over 2 levels",
    );
}

#[test]
fn a_level_of_independent_drivers_is_repaired_the_same_at_one_and_four_threads() {
    same_at_one_and_four(
        "a_level_of_independent_drivers_is_repaired.sn",
        "repaired 16 nets over 1 levels",
    );
}

#[test]
fn nets_across_modules_are_repaired_the_same_at_one_and_four_threads() {
    same_at_one_and_four(
        "loads_shared_between_buffers_get_a_new_input_port.sn",
        "2 buffers, 0 resizes; left: 0 nets with a load in another module",
    );
}

fn diamond_dag_sn(layers: usize) -> String {
    let mut s = String::from(
        "sc.netlist 1
liberty ../../libs/sky130.lib
tech_lef ../../libs/sky130.tlef
cell_lef ../../libs/sky130_fd_sc_hd__buf_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__buf_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__buf_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__buf_8.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_8.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__ebufn_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__ebufn_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__dfxtp_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_4.lef
wire_rc 0.02 0.1
sdc create_clock -name clk -period 10
sdc set_input_delay 0 -clock clk [get_ports {a}]
sdc set_output_delay 0 -clock clk [get_ports {y0 y1}]
",
    );
    let max_x = 900_000 + (i32::try_from(layers).unwrap() + 2) * 500_000;
    let _ = writeln!(s, "die 0 0 {max_x} 100000");
    let _ = writeln!(s, "pin a 0 50000");
    let _ = writeln!(s, "pin y0 {} 30000", max_x - 1000);
    let _ = writeln!(s, "pin y1 {} 70000", max_x - 1000);
    let _ = writeln!(s, "place d0 1000 50000");
    for l in 0..layers {
        let x = 900_000 + i32::try_from(l).unwrap() * 500_000;
        let _ = writeln!(s, "place g{l}_0 {x} 30000");
        let _ = writeln!(s, "place g{l}_1 {x} 70000");
    }
    let _ = writeln!(s, "module top (a, y0, y1);");
    let _ = writeln!(s, "  input a;\n  output y0;\n  output y1;");
    let _ = writeln!(s, "  wire w0;");
    for l in 0..layers {
        let _ = writeln!(s, "  wire n{l}_0;\n  wire n{l}_1;");
    }
    let _ = writeln!(s, "  sky130_fd_sc_hd__inv_1 d0 (.A(a), .Y(w0));");
    let _ = writeln!(
        s,
        "  sky130_fd_sc_hd__nand2_1 g0_0 (.A(w0), .B(w0), .Y(n0_0));"
    );
    let _ = writeln!(
        s,
        "  sky130_fd_sc_hd__nand2_1 g0_1 (.A(w0), .B(w0), .Y(n0_1));"
    );
    for l in 1..layers {
        let p = l - 1;
        let out0 = if l + 1 == layers {
            "y0".to_owned()
        } else {
            format!("n{l}_0")
        };
        let out1 = if l + 1 == layers {
            "y1".to_owned()
        } else {
            format!("n{l}_1")
        };
        let _ = writeln!(
            s,
            "  sky130_fd_sc_hd__nand2_1 g{l}_0 (.A(n{p}_0), .B(n{p}_1), .Y({out0}));"
        );
        let _ = writeln!(
            s,
            "  sky130_fd_sc_hd__nand2_1 g{l}_1 (.A(n{p}_0), .B(n{p}_1), .Y({out1}));"
        );
    }
    let _ = writeln!(s, "endmodule");
    s
}

fn run_dag_with(sn: &str, threads: usize, overflow_rebuild: f64, no_clamp: bool) -> (String, u64) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_design");
    let mut text = NetlistText::read(sn, "diamond_dag.sn", &dir).unwrap();
    let mut defs: Vec<KnobDef> = Vec::new();
    defs.extend(sc_opt::OptKnobs::defs());
    defs.extend(sc_opt::OptBufferKnobs::defs());
    defs.extend(sc_opt::OptRepairDesignKnobs::defs());
    defs.extend(sc_timing::TimingKnobs::defs());
    defs.extend(sc_timing::WireKnobs::defs());
    defs.extend(sc_timing::HfnKnobs::defs());
    defs.extend(sc_synth::knobs::SynthKnobs::defs());
    defs.extend(sc_synth::MapKnobs::defs());
    defs.extend(sc_check::CheckKnobs::defs());
    defs.extend(sc_sat::SatKnobs::defs());
    defs.push(sc_kernel::backend_knob("sta"));
    let mut ctx = Ctx::new(std::mem::replace(text.db_mut(), Db::new()));
    for d in &defs {
        ctx.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    ctx.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(true));
    ctx.env.knobs.insert(
        "timing.overflow_rebuild".to_owned(),
        KnobValue::Float(overflow_rebuild),
    );
    if let Some((r, c)) = text.wire_rc() {
        ctx.env
            .knobs
            .insert("wire.signal_r_kohm_per_um".to_owned(), KnobValue::Float(r));
        ctx.env
            .knobs
            .insert("wire.signal_c_ff_per_um".to_owned(), KnobValue::Float(c));
    }
    let mut pass = RepairDesign::from_knobs(&ctx.db, &ctx.env.knobs, false).unwrap();
    let (out, ctx) = sc_kernel::run_at(threads, || {
        sc_synth::with_subject(&mut ctx.db, |s| {
            let _guard = no_clamp.then(|| sc_opt::hooks::arm(sc_opt::hooks::DrvFault::NoClamp));
            run_pass(&mut ctx.env, &mut pass, s, &NoCheck).unwrap();
        });
        (pass.out.clone(), ctx)
    })
    .unwrap();
    *text.db_mut() = ctx.db;
    (text.print().unwrap(), out.forward_evals)
}

fn run_dag(sn: &str, threads: usize) -> (String, u64) {
    run_dag_with(sn, threads, 0.01, false)
}

#[test]
fn diamond_dag_forward_clamp_scales_linearly_and_is_thread_deterministic() {
    let sn = diamond_dag_sn(12);
    let (p1, evals1) = run_dag(&sn, 1);
    let (p4, evals4) = run_dag(&sn, 4);
    assert_eq!(p1, p4);
    assert_eq!(evals1, evals4);
    assert!(
        evals1 > 0 && evals1 <= 200,
        "forward clamp should run and scale linearly with DAG nets, got {evals1} evaluations"
    );
    // Clamping alters the repair on a chain where input slew violation reaches a downstream gate.
    let (_, clamp_sn, _) = case("a_violating_input_slew_is_clamped_for_its_driver.sn");
    let (clamped_out, _) = run_dag_with(&clamp_sn, 1, 0.01, false);
    let (no_clamp_out, _) = run_dag_with(&clamp_sn, 1, 0.01, true);
    assert_ne!(clamped_out, no_clamp_out);
}

#[test]
fn diamond_dag_clamp_matches_across_renumber_and_no_renumber() {
    let sn = diamond_dag_sn(12);
    let (with_renum, evals_renum) = run_dag_with(&sn, 1, 0.0, false);
    let (no_renum, evals_no_renum) = run_dag_with(&sn, 1, 1.0, false);
    assert_eq!(with_renum, no_renum);
    assert_eq!(evals_renum, evals_no_renum);
}
