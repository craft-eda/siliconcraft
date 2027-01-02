//! The output of `repair_design` is the same at any thread count: cases of the pass tests run at
//! one and at four threads and print the same netlist, placement and notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use craft_api::knob::{KnobDef, KnobValue, Knobs as _};
use craft_db::Db;
use craft_kernel::Ctx;
use craft_pass::{NoCheck, run_pass};
use sc_libbuild::netlist_text::NetlistText;
use sc_opt::RepairDesign;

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

/// The driver moves to a new net and the net of the port gets a repeater.
#[test]
fn the_repeaters_in_front_of_a_port_do_not_depend_on_the_thread_count() {
    same_at_one_and_four(
        "a_load_next_to_a_far_output_port_moves_to_the_net_of_the_driver.sn",
        "2 buffers, 1 resizes",
    );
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

fn opt_ctx(text: &mut NetlistText, self_check: bool, overflow_rebuild: f64) -> Ctx {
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
    defs.extend(craft_sat::SatKnobs::defs());
    defs.push(craft_kernel::backend_knob("sta"));
    let mut ctx = Ctx::new(std::mem::replace(text.db_mut(), Db::new()));
    for d in &defs {
        ctx.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    ctx.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(self_check));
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
    ctx
}

fn run_pass_on_sn(
    sn: &str,
    path: &str,
    threads: usize,
    self_check: bool,
    overflow_rebuild: f64,
    slew_margin: Option<f64>,
    fault: Option<sc_opt::hooks::DrvFault>,
) -> (String, sc_opt::engine::drv::DrvOutcome) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_design");
    let mut text = NetlistText::read(sn, path, &dir).unwrap();
    let mut ctx = opt_ctx(&mut text, self_check, overflow_rebuild);
    if let Some(margin) = slew_margin {
        ctx.env.knobs.insert(
            "opt.buffer.slew_margin".to_owned(),
            KnobValue::Float(margin),
        );
    }
    let mut pass = RepairDesign::from_knobs(&ctx.db, &ctx.env.knobs, false).unwrap();
    let (out, ctx) = craft_kernel::run_at(threads, || {
        sc_synth::with_subject(&mut ctx.db, |s| {
            let _guard = fault.map(sc_opt::hooks::arm);
            run_pass(&mut ctx.env, &mut pass, s, &NoCheck).unwrap();
        });
        (pass.out.clone(), ctx)
    })
    .unwrap();
    *text.db_mut() = ctx.db;
    (text.print().unwrap(), out)
}

fn run_dag_with(sn: &str, threads: usize, overflow_rebuild: f64, no_clamp: bool) -> (String, u64) {
    let fault = no_clamp.then_some(sc_opt::hooks::DrvFault::NoClamp);
    let (printed, out) = run_pass_on_sn(
        sn,
        "diamond_dag.sn",
        threads,
        true,
        overflow_rebuild,
        None,
        fault,
    );
    (printed, out.forward_evals)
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
    // The margin of the `RUN:` line of the case.
    let run = |fault| run_pass_on_sn(&clamp_sn, "clamp.sn", 1, true, 0.01, Some(40.0), fault).0;
    let clamped_out = run(None);
    let no_clamp_out = run(Some(sc_opt::hooks::DrvFault::NoClamp));
    assert_ne!(clamped_out, no_clamp_out);
}

/// The self-check compares the kept clamp with one fresh build of the end state, not one per
/// commit: a build per commit is in proportion to the design, not to the edit.
#[test]
fn the_clamp_self_check_builds_once_however_many_commits_there_are() {
    let sn = diamond_dag_sn(12);
    let (_, out) = run_pass_on_sn(&sn, "diamond_dag.sn", 1, true, 0.01, None, None);
    assert!(
        out.syncs > 1,
        "the case must commit more than once: {}",
        out.syncs
    );
    assert_eq!(out.clamp_checks, 1, "{} commits", out.syncs);
    let (_, off) = run_pass_on_sn(&sn, "diamond_dag.sn", 1, false, 0.01, None, None);
    assert_eq!(off.clamp_checks, 0);
}

#[test]
fn diamond_dag_clamp_matches_across_renumber_and_no_renumber() {
    let sn = diamond_dag_sn(12);
    let (with_renum, evals_renum) = run_dag_with(&sn, 1, 0.0, false);
    let (no_renum, evals_no_renum) = run_dag_with(&sn, 1, 1.0, false);
    assert_eq!(with_renum, no_renum);
    assert_eq!(evals_renum, evals_no_renum);
}

#[test]
fn two_hop_clamp_propagation_is_required() {
    let (run, input, dir) = case("a_clamped_input_slew_propagates_through_two_stages.sn");
    let ok = print_at(&format!("{run} threads=1"), &input, "two_hop.sn", &dir);
    let fault = crate::netlist_host::print_with(
        &format!("{run} threads=1"),
        &input,
        "two_hop.sn",
        &dir,
        Some("drv.no_clamp_propagate"),
    );
    assert!(
        !ok.starts_with("error "),
        "two-hop propagation normal run failed:\n{ok}"
    );
    assert!(
        !fault.starts_with("error "),
        "two-hop propagation fault run failed:\n{fault}"
    );
    assert_ne!(ok, fault, "two-hop propagation should alter repair:\n{ok}");
    // Even without `run.self_check`, disabling propagation changes the repaired netlist.
    let (ok_nocheck, _) = run_pass_on_sn(&input, "two_hop.sn", 1, false, 0.01, Some(60.0), None);
    let (fault_nocheck, _) = run_pass_on_sn(
        &input,
        "two_hop.sn",
        1,
        false,
        0.01,
        Some(60.0),
        Some(sc_opt::hooks::DrvFault::NoClampPropagate),
    );
    assert_ne!(
        ok_nocheck, fault_nocheck,
        "two-hop propagation must alter repair with self_check off:\n{ok_nocheck}"
    );
}

/// A forward clamp that keeps its values after a commit is stale downstream of the edit, and the
/// self-check of `run.self_check` rejects the step with `OPT0135`.
#[test]
fn a_stale_forward_clamp_fails_the_self_check() {
    let (run, input, dir) = case("a_clamped_input_slew_propagates_through_two_stages.sn");
    let ok = print_at(&format!("{run} threads=1"), &input, "two_hop.sn", &dir);
    assert!(!ok.contains("OPT0135"), "{ok}");
    let stale = crate::netlist_host::print_with(
        &format!("{run} threads=1"),
        &input,
        "two_hop.sn",
        &dir,
        Some("drv.clamp_no_update"),
    );
    assert!(
        stale.starts_with("error OPT0135: forward clamp self-check mismatch at vertex "),
        "{stale}"
    );
    assert!(stale.contains("cached raw="), "{stale}");
    assert!(stale.contains("fresh raw="), "{stale}");
}

fn legalized_neighbour_sn() -> (String, Vec<i32>) {
    // `nb0` at 1_203_820, `nb1..nb14` packed inside [1_207_500 .. 1_226_820), and `nb15` at
    // 1_231_420 leave only 5- and 10-site gaps (< 12 sites for `buf_8`) inside the window
    // around the `w0` repeater site, so `PassPlacer` fits `g0` and displaces neighbours while
    // `run.self_check=true` verifies `ClampState` at the end of the run.
    let mut places = String::from("place d0 0 0\nplace s0 2000080 0\n");
    let mut wires = String::from("  wire w0;\n");
    let mut insts = String::from(
        "  sky130_fd_sc_hd__inv_2 d0 (.A(a), .Y(w0));\n  sky130_fd_sc_hd__inv_1 s0 (.A(w0), .Y(y0));\n",
    );
    let mut orig = Vec::with_capacity(16);
    orig.push(1_203_820);
    for i in 0..14 {
        orig.push(1_207_500 + i * 1380);
    }
    orig.push(1_231_420);
    let mut prev_wire = String::from("b");
    for (i, &x) in orig.iter().enumerate() {
        let _ = writeln!(places, "place nb{i} {x} 0");
        if i + 1 < orig.len() {
            let w = format!("wn{i}");
            let _ = writeln!(wires, "  wire {w};");
            let _ = writeln!(
                insts,
                "  sky130_fd_sc_hd__inv_1 nb{i} (.A({prev_wire}), .Y({w}));"
            );
            prev_wire = w;
        } else {
            let _ = writeln!(
                insts,
                "  sky130_fd_sc_hd__inv_1 nb{i} (.A({prev_wire}), .Y(y1));"
            );
        }
    }
    let sn = format!(
        "\
sc.netlist 1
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
cell_lef ../../libs/sky130_fd_sc_hd__ebufn_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__ebufn_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__dfxtp_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_4.lef
wire_rc 0.02 0.1
sdc create_clock -name clk -period 10
sdc set_input_delay 0 -clock clk [get_ports {{a b}}]
sdc set_output_delay 0 -clock clk [get_ports {{y0 y1}}]
die 0 0 2100000 2720
pin a 0 0
pin b 0 0
pin y0 2000080 0
pin y1 2000080 0
{places}module top (a, b, y0, y1);
  input a;
  input b;
  output y0;
  output y1;
{wires}{insts}endmodule
"
    );
    (sn, orig)
}

fn run_legalized_case(sn: &str, nb_count: usize, threads: usize) -> (String, Vec<i32>) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_design");
    let mut text = NetlistText::read(sn, "legalized.sn", &dir).unwrap();
    let mut txn = text.db_mut().begin();
    txn.add_row(
        "r0",
        "unithd",
        craft_core::geom::Point { x: 0, y: 0 },
        craft_core::geom::Orient::N,
        4500,
        craft_core::geom::Point { x: 460, y: 0 },
    );
    let _ = txn.commit("row");

    let mut ctx = opt_ctx(&mut text, true, 0.01);
    let mut pass = RepairDesign::from_knobs(&ctx.db, &ctx.env.knobs, true).unwrap();
    let (_out, ctx) = craft_kernel::run_at(threads, || {
        sc_synth::with_subject(&mut ctx.db, |s| {
            run_pass(&mut ctx.env, &mut pass, s, &NoCheck).unwrap();
        });
        (pass.out.clone(), ctx)
    })
    .unwrap();
    let snap = ctx.db.snapshot();
    let mut nb_xs = Vec::with_capacity(nb_count);
    for i in 0..nb_count {
        let name = format!("nb{i}");
        let nb = (0..snap.design.insts.len())
            .map(craft_core::id::InstId::new)
            .find(|&id| {
                snap.design.insts.is_alive(id) && snap.design.inst_name(id).as_ref() == name
            })
            .unwrap();
        nb_xs.push(*snap.design.insts.x.get(nb.raw()));
    }
    *text.db_mut() = ctx.db;
    (text.print().unwrap(), nb_xs)
}

#[test]
fn legalize_moved_neighbour_passes_clamp_self_check() {
    let (sn, orig) = legalized_neighbour_sn();
    let (out1, nb_x1) = run_legalized_case(&sn, orig.len(), 1);
    let (out4, nb_x4) = run_legalized_case(&sn, orig.len(), 4);
    assert_eq!(out1, out4);
    assert!(
        !out1.contains("PLC00"),
        "expected legal start placement without legalization warning:\n{out1}"
    );
    assert_ne!(
        nb_x1, orig,
        "legalizer should displace at least one packed neighbour:\n{out1}"
    );
    assert_eq!(nb_x1, nb_x4);
}

/// The repair records what the timer did in each wave: the rows `<label>.repair.timer.*` say how
/// often it built again, by cause, and how many edits it patched.
#[test]
fn the_repair_records_the_work_of_the_timer_per_wave() {
    let sn = diamond_dag_sn(12);
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_design");
    let mut text = NetlistText::read(&sn, "diamond_dag.sn", &dir).unwrap();
    let mut ctx = opt_ctx(&mut text, false, 0.01);
    let mut pass = RepairDesign::from_knobs(&ctx.db, &ctx.env.knobs, false).unwrap();
    sc_synth::with_subject(&mut ctx.db, |s| {
        run_pass(&mut ctx.env, &mut pass, s, &NoCheck).unwrap();
    });
    let (_, metrics) = ctx.env.events.take_sorted();
    let sum = |name: &str| {
        let full = format!("repair_design.repair.timer.{name}");
        let rows: Vec<_> = metrics.iter().filter(|m| m.name == full).collect();
        assert!(!rows.is_empty(), "no row {full}");
        assert!(rows.iter().all(|m| m.iter.is_some()), "{full} has no wave");
        rows.iter().map(|m| m.value).sum::<f64>()
    };
    for row in [
        "rebuilds",
        "syncs_current",
        "rebuilds_topology",
        "rebuilds_constants",
    ] {
        let _ = sum(row);
    }
    assert!(pass.out.syncs > 1, "the case must edit more than once");
    assert!(
        sum("topology_patched") >= 1.0,
        "the waves patch the timer: {}",
        sum("topology_patched")
    );
}
