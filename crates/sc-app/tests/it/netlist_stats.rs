//! The statistics of a netlist (`sc_synth::stats`) through the commands that print them.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_db::Db;
use sc_kernel::Ctx;
use serde_json::json;

use std::fmt::Write as _;

use sc_app::Registry;
use sc_cmd_base::BuildId;
use sc_synth::stats::*;

fn run(
    reg: &Registry,
    id: &str,
    ctx: &mut Ctx,
    p: serde_json::Value,
) -> Result<serde_json::Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// A session with the sky130 library loaded and the Verilog `text` read.
fn session(dir: &std::path::Path, text: &str) -> (Registry, Ctx) {
    let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
    let hd = sc_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let lib = dir.join("hd.sclib").display().to_string();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": lib,
    });
    let new_ctx = || {
        let mut ctx = Ctx::new(Db::new());
        for d in sc_libbuild::LibFitKnobs::defs() {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx
    };
    run(&reg, "lib.build", &mut new_ctx(), p).unwrap();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let v = dir.join("n.v");
    std::fs::write(&v, text).unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    (reg, ctx)
}

/// Two flops, three inverters and one NAND2. `qo` has three loads: the NAND2, the last
/// inverter and the output port. The longest path is `a`, inverter, NAND2, inverter, flop.
const SMALL: &str = "module top (clk, a, qo, y);
  input clk;
  input a;
  output qo;
  output y;
  wire n1, n2, n3, n4;
  sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(n1));
  sky130_fd_sc_hd__nand2_1 g1 (.A(n1), .B(qo), .Y(n2));
  sky130_fd_sc_hd__inv_1 i2 (.A(n2), .Y(n3));
  sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(n3), .Q(qo));
  sky130_fd_sc_hd__inv_1 i3 (.A(qo), .Y(n4));
  sky130_fd_sc_hd__dfxtp_1 f2 (.CLK(clk), .D(n4), .Q(y));
endmodule
";

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

#[test]
fn netlist_stats_of_a_small_netlist() {
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), SMALL);
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!((s.cells, s.flops, s.latches, s.clock_gates), (6, 2, 0, 0));
    // 3 inverters and the NAND2 at 3.7536, 2 flops at 20.0192 (the Liberty areas).
    near(s.area_um2, 3.0 * 3.7536 + 3.7536 + 2.0 * 20.0192);
    let sh = &s.shape;
    // Pins: 2 per inverter, 3 for the NAND2, 3 per flop.
    assert_eq!(sh.instance_pins, 15);
    assert_eq!(sh.ports, 4);
    // clk, a, qo, y, n1, n2, n3, n4.
    assert_eq!(sh.nets, 8);
    assert_eq!(sh.logic_depth, 3);
    // Without the inverters the same path is the NAND2 alone.
    assert_eq!(sh.logic_depth_no_repeaters, 1);
    assert_eq!(sh.largest_fanout, 3);
    // Every cell is read: the flop `f2` drives the output port `y`.
    assert_eq!(
        (sh.dead_cells, sh.dead_area_um2.to_bits()),
        (0, 0.0_f64.to_bits())
    );
    let c = &sh.classes;
    assert_eq!((c.inverter.cells, c.logic.cells, c.flop.cells), (3, 1, 2));
    assert_eq!(
        (
            c.buffer.cells,
            c.latch.cells,
            c.clock_gate.cells,
            c.other.cells
        ),
        (0, 0, 0, 0)
    );
    near(c.inverter.area_um2, 3.0 * 3.7536);
    near(c.logic.area_um2, 3.7536);
    near(c.flop.area_um2, 2.0 * 20.0192);
    assert_eq!(
        sh.cell_mix,
        CellMix {
            inverters: 3,
            buffers: 0,
            flops: 2,
            other: 1
        }
    );
    near(sh.flop_area_share, 2.0 * 20.0192 / s.area_um2);
}

#[test]
fn array_keys_take_off_the_indices_and_the_suffix() {
    for (name, want) in [
        ("mem_reg[3]", "mem"),
        ("ic.data_q_reg[3][17]", "ic.data_q"),
        ("data_q_reg_3_", "data_q"),
        ("data_q_reg_3__17_", "data_q"),
        ("count_q[5]", "count_q"),
        ("plain", "plain"),
        ("a_1", "a"),
        ("bus_reg", "bus"),
    ] {
        assert_eq!(array_key(name), want, "{name}");
    }
}

/// 70 flops of one array, 5 of another, and two nets with more than 32 loads.
#[test]
fn flop_arrays_and_high_fanout_nets_are_counted() {
    let mut v = String::from("module top (clk, d, y);\n  input clk;\n  input d;\n  output y;\n");
    for i in 0..74 {
        let _ = writeln!(v, "  wire q{i};");
    }
    for i in 0..70 {
        let _ = writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 \\mem_reg[{i}]  (.CLK(clk), .D(d), .Q(q{i}));"
        );
    }
    for i in 0..4 {
        let _ = writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 \\small_reg[{i}]  (.CLK(clk), .D(d), .Q(q{}));",
            70 + i
        );
    }
    v.push_str(
        "  sky130_fd_sc_hd__dfxtp_1 \\small_reg[4]  (.CLK(clk), .D(d), .Q(y));\nendmodule\n",
    );
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), &v);
    let s = netlist_stats(&ctx.db).unwrap();
    let sh = &s.shape;
    assert_eq!(s.flops, 75);
    // Only the group of 70 reaches 64.
    assert_eq!(sh.flop_array_cells, 70);
    near(sh.flop_array_area_share, 70.0 / 75.0);
    // `clk` and `d` have 75 loads; every other net has at most one.
    assert_eq!(sh.high_fanout_nets, 2);
    assert_eq!(sh.nets, 3 + 74);
    near(sh.high_fanout_net_share, 2.0 / 77.0);
    // The same at one and eight threads.
    let one = sc_kernel::run_at(1, || netlist_stats(&ctx.db)).unwrap();
    let eight = sc_kernel::run_at(8, || netlist_stats(&ctx.db)).unwrap();
    assert_eq!(one, eight);
}

/// Eight flops as 4 rows by 2 bits and one a22oi-like first level per pair of rows and bit.
fn memory(pairs: [[(u32, u32); 2]; 2]) -> String {
    let mut v = String::from(
        "module top (clk, d, y0, y1);\n  input clk;\n  input d;\n  output y0;\n  output y1;\n",
    );
    for r in 0..4 {
        for b in 0..2 {
            let _ = writeln!(v, "  wire q{r}_{b};");
            let _ = writeln!(
                v,
                "  sky130_fd_sc_hd__dfxtp_1 \\mem_reg[{r}][{b}]  (.CLK(clk), .D(d), .Q(q{r}_{b}));"
            );
        }
    }
    for (b, ps) in pairs.iter().enumerate() {
        for (k, (x, y)) in ps.iter().enumerate() {
            let _ = writeln!(v, "  wire h{b}_{k};");
            let _ = writeln!(
                v,
                "  sky130_fd_sc_hd__nand2_1 g{b}_{k} (.A(q{x}_{b}), .B(q{y}_{b}), .Y(h{b}_{k}));"
            );
        }
        let _ = writeln!(
            v,
            "  sky130_fd_sc_hd__nand2_1 t{b} (.A(h{b}_0), .B(h{b}_1), .Y(y{b}));"
        );
    }
    v.push_str("endmodule\n");
    v
}

#[test]
fn the_census_counts_row_groupings_and_shared_pairs() {
    let dir = tempfile::tempdir().unwrap();
    // Bit 0 pairs (0,1) (2,3); bit 1 pairs (0,2) (1,3): two groupings, none shared.
    let (_, ctx) = session(dir.path(), &memory([[(0, 1), (2, 3)], [(0, 2), (1, 3)]]));
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!(s.shape.array_memories, 1);
    assert_eq!(s.shape.array_groupings_max, 2);
    assert_eq!(s.shape.array_shared_pairs_min, 0);
    // The same pairs for both bits: one grouping, both pairs shared.
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), &memory([[(0, 1), (2, 3)], [(0, 1), (2, 3)]]));
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!(s.shape.array_groupings_max, 1);
    assert_eq!(s.shape.array_shared_pairs_min, 2);
}

#[test]
fn row_and_bit_come_from_the_last_two_indices() {
    assert_eq!(row_bit("mem_reg[3][5]"), Some((3, 5)));
    assert_eq!(row_bit("u[2]/mem_reg[3][5]"), Some((3, 5)));
    assert_eq!(row_bit("mem_3__5_"), Some((3, 5)));
    assert_eq!(row_bit("small_reg[4]"), None);
}

/// Two instances of a module.
const HIER: &str = "module stage (a, y);
  input a;
  output y;
  wire n;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(n));
  sky130_fd_sc_hd__inv_1 g1 (.A(n), .Y(y));
endmodule
module top (a, y);
  input a;
  output y;
  wire n0;
  stage s0 (.a(a), .y(n0));
  stage s1 (.a(n0), .y(y));
endmodule
";

/// A module that the top instantiates twice counts twice; the depth is that of one module.
#[test]
fn instances_of_a_module_count_every_time() {
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), HIER);
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!((s.cells, s.flops), (4, 0));
    near(s.area_um2, 4.0 * 3.7536);
    let sh = &s.shape;
    // Each `stage`: 4 pins; the top: 2 per module instance.
    assert_eq!(sh.instance_pins, 2 * 4 + 4);
    // The top has a, y, n0; each `stage` a, y, n.
    assert_eq!(sh.nets, 3 + 2 * 3);
    assert_eq!(sh.ports, 2);
    // The path through `s0` and `s1` is not followed: 2 cells in one module.
    assert_eq!(sh.logic_depth, 2);
    // `n0` drives the input of `s1` only.
    assert_eq!(sh.largest_fanout, 1);
    assert_eq!(sh.cell_mix.inverters, 4);
    assert_eq!(sh.cell_mix.other, 0);
}

/// The stage `expand` runs with every `buffering` (and with `scan`), and the stage `uniquify` runs
/// only when a window names it: a window of `uniquify` alone with `buffering` off still copies.
#[test]
fn expand_runs_with_every_buffering_and_uniquify_only_when_named() {
    for mode in ["off", "logical", "full"] {
        for scan in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (reg, mut ctx) = session(dir.path(), HIER);
            let out = crate::synth_check::stage(
                &reg,
                &mut ctx,
                "expand",
                json!({"buffering": mode, "scan": scan}),
            )
            .unwrap();
            assert!(out["scopes"].as_u64().unwrap() > 0, "{mode} {scan}: {out}");
            assert_eq!(out["copies"], 0, "{mode} {scan}: {out}");
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = session(dir.path(), HIER);
    let out = crate::synth_check::stage(
        &reg,
        &mut ctx,
        "uniquify",
        json!({"buffering": "off", "scan": false}),
    )
    .unwrap();
    assert_eq!(out["copies"], 1, "{out}");
}

/// The whole result is the same at 1, 2 and 8 threads, on a design of two modules.
#[test]
fn stats_do_not_depend_on_the_thread_count() {
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), HIER);
    let snap = ctx.db.snapshot();
    let (stats, area, share) = sc_kernel::determinism_check(|| {
        let s = design_stats(&snap.design).unwrap();
        let (area, share) = (s.area_um2.to_bits(), s.shape.flop_area_share.to_bits());
        (
            NetlistStats {
                area_um2: 0.0,
                shape: NetlistShape {
                    flop_area_share: 0.0,
                    classes: CellClasses {
                        inverter: ClassTally {
                            area_um2: 0.0,
                            ..s.shape.classes.inverter
                        },
                        ..s.shape.classes
                    },
                    ..s.shape.clone()
                },
                ..s
            },
            area,
            share,
        )
    });
    assert_eq!(
        stats,
        NetlistStats {
            cells: 4,
            flops: 0,
            latches: 0,
            clock_gates: 0,
            area_um2: 0.0,
            shape: NetlistShape {
                instance_pins: 12,
                ports: 2,
                nets: 9,
                logic_depth: 2,
                logic_depth_no_repeaters: 0,
                largest_fanout: 1,
                cell_mix: CellMix {
                    inverters: 4,
                    buffers: 0,
                    flops: 0,
                    other: 0
                },
                classes: CellClasses {
                    inverter: ClassTally {
                        cells: 4,
                        area_um2: 0.0
                    },
                    ..CellClasses::default()
                },
                dead_cells: 0,
                dead_area_um2: 0.0,
                flop_area_share: 0.0,
                flop_array_cells: 0,
                flop_array_area_share: 0.0,
                array_memories: 0,
                array_groupings_max: 0,
                array_shared_pairs_min: 0,
                high_fanout_nets: 0,
                high_fanout_net_share: 0.0,
            },
        }
    );
    assert_eq!(area, (4.0_f64 * 3.7536).to_bits());
    assert_eq!(share, 0.0_f64.to_bits());
}

/// A loop of two inverters has no depth, nor has the inverter it feeds; the chain of two
/// inverters beside it has depth 2 and the count ends.
#[test]
fn logic_depth_ends_on_a_combinational_loop() {
    let text = "module top (a, y, z);
  input a;
  output y;
  output z;
  wire n1, n2, n3;
  sky130_fd_sc_hd__inv_1 i1 (.A(n2), .Y(n1));
  sky130_fd_sc_hd__inv_1 i2 (.A(n1), .Y(n2));
  sky130_fd_sc_hd__inv_1 i5 (.A(n1), .Y(z));
  sky130_fd_sc_hd__inv_1 i3 (.A(a), .Y(n3));
  sky130_fd_sc_hd__inv_1 i4 (.A(n3), .Y(y));
endmodule
";
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), text);
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!(s.cells, 5);
    assert_eq!(s.shape.logic_depth, 2);
    // `n1` is read by `i2` and `i5`.
    assert_eq!(s.shape.largest_fanout, 2);
}

/// A net with two combinational drivers is driven by the last one in instance order: `k`
/// waits for `j2` (after `j1`), so the depth is 3, not the 2 of `i1` then `k`.
#[test]
fn a_net_with_two_drivers_takes_the_last() {
    let text = "module top (a, b, y);
  input a;
  input b;
  output y;
  wire n, m;
  sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(n));
  sky130_fd_sc_hd__inv_1 j1 (.A(b), .Y(m));
  sky130_fd_sc_hd__inv_1 j2 (.A(m), .Y(n));
  sky130_fd_sc_hd__inv_1 k (.A(n), .Y(y));
endmodule
";
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), text);
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!(s.cells, 4);
    assert_eq!(s.shape.logic_depth, 3);
    assert_eq!(s.shape.nets, 5);
}

/// The path `a`, `i1`, `g0`, `b1`, `g1`, `y` has two inverter or buffer levels and two logic
/// levels. `i2`, `g2` and `f2` are dead: `f2` drives nothing, `g2` and `i2` only feed it,
/// while `i1` and the flop `f1` are read through `g1` and `g0`.
const DEAD: &str = "module top (clk, a, y);
  input clk;
  input a;
  output y;
  wire n0, n1, n2, n3, n4, n5, q;
  sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(n1));
  sky130_fd_sc_hd__nand2_1 g0 (.A(n1), .B(q), .Y(n0));
  sky130_fd_sc_hd__buf_1 b1 (.A(n0), .X(n2));
  sky130_fd_sc_hd__nand2_1 g1 (.A(n2), .B(n1), .Y(y));
  sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(n1), .Q(q));
  sky130_fd_sc_hd__inv_1 i2 (.A(a), .Y(n3));
  sky130_fd_sc_hd__nand2_1 g2 (.A(n3), .B(n1), .Y(n4));
  sky130_fd_sc_hd__dfxtp_1 f2 (.CLK(clk), .D(n4), .Q(n5));
endmodule
";

/// Cells that nothing reads are found through the cells that only feed them, and the depth
/// without inverters and buffers counts the logic cells only.
#[test]
fn dead_cells_and_the_depth_without_repeaters() {
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), DEAD);
    let s = netlist_stats(&ctx.db).unwrap();
    let sh = &s.shape;
    assert_eq!(s.cells, 8);
    assert_eq!(sh.dead_cells, 3);
    near(sh.dead_area_um2, 3.7536 + 3.7536 + 20.0192);
    // The longest path: inverter, NAND2, buffer, NAND2.
    assert_eq!(sh.logic_depth, 4);
    assert_eq!(sh.logic_depth_no_repeaters, 2);
    let c = &sh.classes;
    assert_eq!(
        (
            c.inverter.cells,
            c.buffer.cells,
            c.logic.cells,
            c.flop.cells
        ),
        (2, 1, 3, 2)
    );
    near(
        c.inverter.area_um2 + c.buffer.area_um2 + c.logic.area_um2 + c.flop.area_um2,
        s.area_um2,
    );
}

/// A module that is instantiated twice counts its dead cells twice, and a cell that a
/// module instance reads is not dead.
#[test]
fn dead_cells_count_every_instance_and_instance_pins_read() {
    let text = "module stage (a, y);
  input a;
  output y;
  wire n, m;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
  sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(n));
  sky130_fd_sc_hd__inv_1 g2 (.A(n), .Y(m));
endmodule
module top (a, y, z);
  input a;
  output y;
  output z;
  wire n0, n1, n2;
  sky130_fd_sc_hd__inv_1 t0 (.A(a), .Y(n0));
  stage s0 (.a(n0), .y(y));
  stage s1 (.a(n0), .y(z));
endmodule
";
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), text);
    let s = netlist_stats(&ctx.db).unwrap();
    // `g1` and `g2` are dead in each of the two instances; `t0` is read by the instances.
    assert_eq!(s.cells, 1 + 2 * 3);
    assert_eq!(s.shape.dead_cells, 4);
    near(s.shape.dead_area_um2, 4.0 * 3.7536);
}

/// The cell that drives an output port bit that no instance of the module reads is dead, in
/// each instance; it is not dead when one instance reads the bit.
#[test]
fn a_cell_on_an_output_port_that_no_instance_reads_is_dead() {
    let stage = "module stage (a, y, z);
  input a;
  output y;
  output z;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
  sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(z));
endmodule
";
    let unread = format!(
        "{stage}module top (a, y);
  input a;
  output y;
  wire n0, u0, u1;
  stage s0 (.a(a), .y(n0), .z(u0));
  stage s1 (.a(n0), .y(y), .z(u1));
endmodule
"
    );
    let read = format!(
        "{stage}module top (a, y, w);
  input a;
  output y;
  output w;
  wire n0, u0;
  stage s0 (.a(a), .y(n0), .z(u0));
  stage s1 (.a(n0), .y(y), .z(w));
endmodule
"
    );
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), &unread);
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!(s.cells, 4);
    // `g1` of both instances drives `z`, which neither instance reads.
    assert_eq!(s.shape.dead_cells, 2);
    near(s.shape.dead_area_um2, 2.0 * 3.7536);
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), &read);
    let s = netlist_stats(&ctx.db).unwrap();
    // `s1` reads `z` through the top output `w`, so the module keeps `g1`.
    assert_eq!(s.shape.dead_cells, 0);
}

/// A parent cell that nothing reads does not keep the child cell that drives it alive: the
/// NAND `g1` is unread, so the inverter in `child` that only `g1` reads is dead too.
#[test]
fn a_dead_reader_in_the_parent_does_not_keep_the_child_cell() {
    let text = "module child (a, y);
  input a;
  output y;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
endmodule
module top (a, o);
  input a;
  output o;
  wire n, m;
  child c0 (.a(a), .y(n));
  sky130_fd_sc_hd__nand2_1 g1 (.A(n), .B(a), .Y(m));
  sky130_fd_sc_hd__inv_1 g2 (.A(a), .Y(o));
endmodule
";
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), text);
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!(s.cells, 3);
    assert_eq!(s.shape.dead_cells, 2);
    near(s.shape.dead_area_um2, 2.0 * 3.7536);
}

/// Two levels: `top` leaves `B.z` unread, and `B.z` is driven by `A.y` only, so the cone of
/// `A` is dead although `B` has a reader on the net of the pin of `A`.
#[test]
fn the_dead_cone_goes_down_two_levels() {
    let text = "module A (a, y);
  input a;
  output y;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
endmodule
module B (a, y, z);
  input a;
  output y;
  output z;
  sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(y));
  A ai (.a(a), .y(z));
endmodule
module top (a, o);
  input a;
  output o;
  wire u;
  B bi (.a(a), .y(o), .z(u));
endmodule
";
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), text);
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!(s.cells, 2);
    assert_eq!(s.shape.dead_cells, 1);
    near(s.shape.dead_area_um2, 3.7536);
}

/// A cell with no output pin is kept (a filler), and a flop that only a loop through itself
/// reads is dead with its inverter, while a loop that an output port reads is live.
#[test]
fn a_kept_cell_and_flop_loops() {
    let text = "module top (clk, a, y, z);
  input clk;
  input a;
  output y;
  output z;
  wire q, d, d2;
  sky130_fd_sc_hd__decap_3 fill ();
  sky130_fd_sc_hd__inv_1 i0 (.A(q), .Y(d));
  sky130_fd_sc_hd__dfxtp_1 f0 (.CLK(clk), .D(d), .Q(q));
  sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(y));
  sky130_fd_sc_hd__inv_1 i2 (.A(z), .Y(d2));
  sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(d2), .Q(z));
endmodule
";
    let dir = tempfile::tempdir().unwrap();
    let (_, ctx) = session(dir.path(), text);
    let s = netlist_stats(&ctx.db).unwrap();
    assert_eq!(s.cells, 6);
    assert_eq!(s.shape.classes.other.cells, 1);
    // `i0` and `f0` read only each other.
    assert_eq!(s.shape.dead_cells, 2);
    near(s.shape.dead_area_um2, 3.7536 + 20.0192);
}

/// Without a library there are no cells to count: no statistics, not zeros.
#[test]
fn no_library_means_no_statistics() {
    assert_eq!(netlist_stats(&Db::new()), None);
}

/// The output of the commands carries the statistics.
#[test]
fn commands_print_the_statistics() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = session(dir.path(), SMALL);
    let out = crate::synth_check::stage(&reg, &mut ctx, "uniquify", json!({})).unwrap();
    assert_eq!(out["copies"], 0);
    assert_eq!(out["netlist"]["cells"], 6);
    assert_eq!(out["netlist"]["flops"], 2);
    assert_eq!(out["netlist"]["instance_pins"], 15);
    assert_eq!(out["netlist"]["logic_depth"], 3);
    assert_eq!(out["netlist"]["cell_mix"]["inverters"], 3);
    assert_eq!(out["netlist"]["logic_depth_no_repeaters"], 1);
    assert_eq!(out["netlist"]["dead_cells"], 0);
    assert_eq!(out["netlist"]["classes"]["flop"]["cells"], 2);
    assert_eq!(out["netlist"]["classes"]["inverter"]["cells"], 3);
    let v = dir.path().join("o.v");
    let out = run(
        &reg,
        "io.write_verilog",
        &mut ctx,
        json!({"out": v, "hierarchy": "stored"}),
    )
    .unwrap();
    assert_eq!(out["netlist"]["cells"], 6);
    assert_eq!(
        out["netlist"]["netlist_bytes"],
        std::fs::metadata(&v).unwrap().len()
    );
}
