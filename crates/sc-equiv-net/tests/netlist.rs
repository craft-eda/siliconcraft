//! Tests of the netlist mapping: hand-written netlists of sky130 cells, the bit rules checked
//! by evaluating the combinational nodes of the mapped model, every refusal, and (when the
//! file exists) the ibex netlist of `SC_IBEX_NETLIST`, with its top `SC_IBEX_TOP` and clock port
//! `SC_IBEX_CLOCK` (needs `SC_SKY130_HD`, set by `nix develop`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test code: a failed unwrap is the failure"
)]

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::{CellLib, from_liberty};
use sc_equiv_model::ir::{Bit4, Dir, InstTarget, Model, Module, Op, SigId};
use sc_equiv_model::rules::Rules;
use sc_equiv_net::{CellDeps, map_netlist, map_netlist_with};
use sc_liberty::{Library, SeqKind};
use sc_verilog::model::{Conns, Expr, Netlist};

struct Lib {
    liberty: Library,
    cells: CellLib,
    deps: CellDeps,
}

fn lib() -> &'static Lib {
    static LIB: OnceLock<Lib> = OnceLock::new();
    LIB.get_or_init(|| {
        let dir = std::env::var("SC_SKY130_HD").expect("SC_SKY130_HD (run inside nix develop)");
        let path = format!("{dir}/sky130_fd_sc_hd__tt_025C_1v80.lib");
        let bytes = std::fs::read(&path).unwrap();
        let (lib, _) = sc_liberty::read(&bytes, &path).unwrap();
        let cells = from_liberty(&lib).unwrap();
        let deps = CellDeps::from_liberty(&lib);
        Lib {
            liberty: lib,
            cells,
            deps,
        }
    })
}

fn parse(src: &str) -> Netlist<'_> {
    sc_verilog::read(src.as_bytes(), "t.v").unwrap().0
}

fn map(src: &str, top: &str) -> Result<Model, Vec<Diagnostic>> {
    let l = lib();
    map_netlist_with(&parse(src), top, &l.cells, &l.deps)
}

fn codes(r: Result<Model, Vec<Diagnostic>>) -> Vec<String> {
    r.expect_err("a refusal")
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

/// `src` is refused with `code` and with no other code.
fn refused(src: &str, top: &str, code: &str) {
    let c = codes(map(src, top));
    assert!(
        !c.is_empty() && c.iter().all(|x| x == code),
        "{c:?} is not {code} alone for:\n{src}"
    );
}

// ---- a small evaluator of the combinational nodes (constants, concat, slice, tristate) ----

fn eval(m: &Module, inputs: &[(&str, u64)]) -> HashMap<SigId, Vec<Bit4>> {
    let mut v: HashMap<SigId, Vec<Bit4>> = HashMap::new();
    for p in m.ports.iter().filter(|p| p.dir == Dir::In) {
        let w = m.sigs[p.sig.index()].width;
        let val = inputs
            .iter()
            .find(|(n, _)| *n == p.name.to_string())
            .map_or(0, |x| x.1);
        v.insert(
            p.sig,
            (0..w)
                .map(|i| {
                    if val >> i & 1 == 1 {
                        Bit4::One
                    } else {
                        Bit4::Zero
                    }
                })
                .collect(),
        );
    }
    loop {
        let mut progress = false;
        for n in &m.nodes {
            if v.contains_key(&n.out) || !n.args.iter().all(|a| v.contains_key(a)) {
                continue;
            }
            let val = match &n.op {
                Op::Const(b) => b.bits().to_vec(),
                Op::Concat => n.args.iter().rev().flat_map(|a| v[a].clone()).collect(),
                Op::Slice { lo, width } => {
                    v[&n.args[0]][*lo as usize..(*lo + *width) as usize].to_vec()
                }
                Op::Tristate { en, d } => {
                    if !v.contains_key(en) || !v.contains_key(d) {
                        continue;
                    }
                    match v[en][0] {
                        Bit4::One => v[d].clone(),
                        _ => vec![Bit4::Z; v[d].len()],
                    }
                }
                other => panic!("the evaluator has no {other:?}"),
            };
            v.insert(n.out, val);
            progress = true;
        }
        if !progress {
            return v;
        }
    }
}

fn out_bits(m: &Module, v: &HashMap<SigId, Vec<Bit4>>, port: &str) -> String {
    let p = m.ports.iter().find(|p| p.name.to_string() == port).unwrap();
    v[&p.sig].iter().rev().map(|b| b.to_char()).collect()
}

// ---- hand-written netlists of sky130 cells ----

const CELLS: &str = "
module top (clk, rst_n, en, a, b, y, q, gclk);
  input clk;
  input rst_n;
  input en;
  input a;
  input b;
  output y;
  output q;
  output gclk;
  wire n1, n2, d;
  sky130_fd_sc_hd__inv_1 u_inv (.A(a), .Y(n1));
  sky130_fd_sc_hd__nand2_1 u_nand (.A(n1), .B(b), .Y(y));
  sky130_fd_sc_hd__inv_1 u_fb (.A(q), .Y(n2));
  sky130_fd_sc_hd__nand2_1 u_d (.A(n2), .B(y), .Y(d));
  sky130_fd_sc_hd__dfrtp_1 u_ff (.CLK(clk), .D(d), .RESET_B(rst_n), .Q(q));
  sky130_fd_sc_hd__dlclkp_1 u_icg (.CLK(clk), .GATE(en), .GCLK(gclk));
endmodule
";

#[test]
fn cells_flop_and_clock_gate_are_mapped() {
    let m = map(CELLS, "top").unwrap();
    // The top and one functional module for each distinct cell with a function (inv_1,
    // nand2_1, dfrtp_1); the clock gate cell has none.
    assert_eq!(m.modules.len(), 4);
    let names: Vec<&str> = m.modules.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(
        names[1..].iter().copied().collect::<HashSet<_>>(),
        HashSet::from([
            "sky130_fd_sc_hd__inv_1",
            "sky130_fd_sc_hd__nand2_1",
            "sky130_fd_sc_hd__dfrtp_1"
        ])
    );
    let t = &m.modules[0];
    // Five plain instances; the gate keeps no cell instance (no output pin is left).
    assert_eq!(t.insts.len(), 5);
    assert_eq!(t.clock_gates.len(), 1);
    let by_name: HashMap<&str, _> = t.insts.iter().map(|i| (i.name.as_flat(), i)).collect();
    let InstTarget::Module(id) = by_name["u_ff"].target else {
        panic!("a flop with a function is a module instance")
    };
    let ff = &m.modules[id.index()];
    assert_eq!(ff.name, "sky130_fd_sc_hd__dfrtp_1");
    assert_eq!(ff.regs.len(), 1);
    let dirs: HashMap<&str, Dir> = by_name["u_ff"]
        .conns
        .iter()
        .map(|c| (c.port.as_str(), c.dir))
        .collect();
    assert_eq!(dirs["Q"], Dir::Out);
    assert_eq!(dirs["D"], Dir::In);
    assert_eq!(dirs["CLK"], Dir::In);
    // The gate cell is the gate node only: the clock, the enable and the gated clock.
    assert!(!by_name.contains_key("u_icg"));
    // Ports in header order with scalar names.
    let names: Vec<String> = t.ports.iter().map(|p| p.name.to_string()).collect();
    assert_eq!(names, ["clk", "rst_n", "en", "a", "b", "y", "q", "gclk"]);
    // The gate has te = 0 (the cell has no test pin).
    let g = &t.clock_gates[0];
    let te = t.nodes.iter().find(|n| n.out == g.te).unwrap();
    assert_eq!(
        te.op,
        Op::Const(sc_equiv_model::ir::Bits4::new(vec![Bit4::Zero]))
    );
}

/// The mapped netlist computes what its cells compute: `y = !(!a & b)` is `a | !b`.
#[test]
fn a_netlist_of_cells_evaluates_as_the_cells_compute() {
    use sc_equiv_model::aig::{AigBuilder, Trace, eval};
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    let src = "module t (a, b, y, z); input a, b; output y, z;
        wire n1;
        sky130_fd_sc_hd__inv_1 u_inv (.A(a), .Y(n1));
        sky130_fd_sc_hd__nand2_1 u_nand (.A(n1), .B(b), .Y(y));
        sky130_fd_sc_hd__inv_1 u_z (.A(b), .Y(z)); endmodule";
    let m = map(src, "t").unwrap();
    let rules = Rules::exact();
    let nets = clock_nets_with(&m, &ClockSpec::None, &rules).unwrap();
    let mut b = AigBuilder::new();
    let blasted = one_clock(
        &m,
        &nets,
        sc_equiv_model::blast::Encoding::Two,
        &rules,
        &mut b,
    )
    .unwrap();
    let aig = b.finish().unwrap();
    let port = |n: &str| {
        let p = m.modules[0]
            .ports
            .iter()
            .find(|p| p.name.to_string() == n)
            .unwrap();
        blasted.sigs[&p.sig][0]
    };
    let steps: Vec<Vec<bool>> = (0..4u32)
        .map(|i| vec![i & 1 == 1, i >> 1 & 1 == 1])
        .collect();
    let ev = eval(
        &aig,
        &Trace {
            init: aig.latches().iter().map(|_| false).collect(),
            steps: steps.clone(),
        },
    );
    for (t, st) in steps.iter().enumerate() {
        let (a, bb) = (st[0], st[1]);
        assert_eq!(ev.value(t, port("y").v), a || !bb, "y at {st:?}");
        assert_eq!(ev.value(t, port("z").v), !bb, "z at {st:?}");
    }
}

#[test]
fn a_clock_gate_with_a_test_enable_binds_it_to_te() {
    let src = "module t (clk, en, tst, g); input clk, en, tst; output g;
        sky130_fd_sc_hd__sdlclkp_1 u (.CLK(clk), .GATE(en), .SCE(tst), .GCLK(g)); endmodule";
    let m = map(src, "t").unwrap();
    let t = &m.modules[0];
    let port = |n: &str| {
        t.ports
            .iter()
            .find(|p| p.name.to_string() == n)
            .unwrap()
            .sig
    };
    let g = &t.clock_gates[0];
    assert_eq!(
        (g.clk, g.en, g.te, g.gclk),
        (port("clk"), port("en"), port("tst"), port("g"))
    );
    // Both are inputs of the gate node; no output pin is left, so no cell instance stays.
    assert!(t.insts.is_empty(), "{:?}", t.insts);
}

#[test]
fn a_ring_through_a_flop_is_no_loop_but_a_ring_of_gates_is() {
    // The flop is a register in its functional module: q -> u_fb -> u_d -> u_ff.D -> q is no
    // loop, with or without dependency tables.
    let l = lib();
    map_netlist(&parse(CELLS), "top", &l.cells).unwrap();
    // Two inverters in a ring are a combinational loop.
    let src = "module t (y); output y; wire a;
        sky130_fd_sc_hd__inv_1 u1 (.A(y), .Y(a));
        sky130_fd_sc_hd__inv_1 u2 (.A(a), .Y(y)); endmodule";
    assert!(codes(map(src, "t")).contains(&"EQV0303".to_owned()));
}

#[test]
fn a_cell_that_cannot_be_built_is_a_black_box_with_the_reason() {
    // Every sky130 hd cell builds, so the two cells that cannot be built come from a small
    // library: clear and preset both active hold the register (`N`, EQV0338), and a read
    // second state variable that must hold its own `L` (EQV0343). Each is used twice.
    let text = r#"library (t) {
  cell (FFN) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : N; clear_preset_var2 : N; }
  }
  cell (FFLL) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : L; clear_preset_var2 : L; }
  }
}"#;
    let (lib, _) = sc_liberty::read(text.as_bytes(), "t.lib").unwrap();
    let cells = from_liberty(&lib).unwrap();
    let deps = CellDeps::from_liberty(&lib);
    let src = "module t (clk, d, r, s, q1, q2, q3, q4); input clk, d, r, s; output q1, q2, q3, q4;
        FFN u1 (.CLK(clk), .D(d), .RB(r), .SB(s), .Q(q1));
        FFN u2 (.CLK(clk), .D(d), .RB(r), .SB(s), .Q(q2));
        FFLL u3 (.CLK(clk), .D(d), .RB(r), .SB(s), .Q(q3));
        FFLL u4 (.CLK(clk), .D(d), .RB(r), .SB(s), .Q(q4)); endmodule";
    let m = map_netlist_with(&parse(src), "t", &cells, &deps).unwrap();
    let got: Vec<(&str, bool, bool)> = { m.modules[0].insts.iter() }
        .map(|i| {
            let InstTarget::Cell(c) = &i.target else {
                panic!("{:?}", i.target)
            };
            let u = c.unmodelled.as_ref().expect("a reason");
            let names = |cell: &str| u.why.contains(cell);
            (u.code.as_str(), names("`FFN`"), names("`FFLL`"))
        })
        .collect();
    let (ffn, ffll) = (("EQV0338", true, false), ("EQV0343", false, true));
    assert_eq!(got, [ffn, ffn, ffll, ffll]);
}

#[test]
fn unconnected_cell_pins_are_bound_to_undriven_nets_or_unread_signals() {
    // A cell with a function is a module, which has every port bound.
    let src = "module t (a, y); input a; output y;
        sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y)); endmodule";
    let m = map(src, "t").unwrap();
    assert_eq!(m.modules[0].insts[0].conns.len(), 2);
    let src = "module t (a, y); input a; output y;
        sky130_fd_sc_hd__nand2_1 u (.A(a), .B(), .Y(y)); endmodule";
    let m = map(src, "t").unwrap();
    let mut pins: Vec<&str> = m.modules[0].insts[0]
        .conns
        .iter()
        .map(|c| c.port.as_str())
        .collect();
    pins.sort_unstable();
    assert_eq!(pins, ["A", "B", "Y"]);
    // Unused outputs are bound too.
    let src = "module t (a, y); input a; output y;
        sky130_fd_sc_hd__fa_1 u (.A(a), .B(a), .CIN(a), .SUM(y)); endmodule";
    let m = map(src, "t").unwrap();
    assert_eq!(m.modules[0].insts[0].conns.len(), 5);
    // A cell without a function stays a black box and binds only what the netlist connects.
    let src = "module t (a); input a;
        sky130_fd_sc_hd__diode_2 u (.DIODE(a)); endmodule";
    let m = map(src, "t").unwrap();
    assert!(matches!(m.modules[0].insts[0].target, InstTarget::Cell(_)));
}

// ---- bit rules ----

#[test]
fn port_names_and_bit_order() {
    let src = "module t (a, w, \\q[3] , y);
        input [3:0] a; output [0:3] w; input \\q[3] ; output y;
        assign w = a; assign y = \\q[3] ; endmodule";
    let m = map(src, "t").unwrap();
    let names: Vec<String> = m.modules[0]
        .ports
        .iter()
        .map(|p| p.name.to_string())
        .collect();
    assert_eq!(names, ["a[3:0]", "w[0:3]", "q\\[3\\]", "y"]);
    let t = &m.modules[0];
    let v = eval(t, &[("a[3:0]", 0b0110)]);
    // `w = a` copies position by position, from the rightmost declared bit.
    assert_eq!(out_bits(t, &v, "w[0:3]"), "0110");
}

#[test]
fn selects_concat_and_replication_follow_the_declared_order() {
    let src = "module t (a, y, z, u, v);
        input [3:0] a; output [3:0] y; output [1:0] z; output [5:0] u; output [1:0] v;
        wire [0:3] w;
        assign w = a;
        assign y = {a[0], a[1], a[2], a[3]};
        assign z = w[1:2];
        assign u = {a[3:2], 2'b01, {2{a[0]}}};
        assign v = {a[1], a[3]};
      endmodule";
    let m = map(src, "t").unwrap();
    let t = &m.modules[0];
    // a = 1010: bit1 and bit3 set.
    let v = eval(t, &[("a[3:0]", 0b1010)]);
    // y bit k = a bit 3-k.
    assert_eq!(out_bits(t, &v, "y[3:0]"), "0101");
    // w = a; w[1:2] = {w[1], w[2]}; w[i] is model bit 3-i = a bit 3-i. w[1] = a2 = 0, w[2] = a1 = 1.
    assert_eq!(out_bits(t, &v, "z[1:0]"), "01");
    // {a[3:2], 01, a0, a0} = {1,0, 0,1, 0,0}.
    assert_eq!(out_bits(t, &v, "u[5:0]"), "100100");
    assert_eq!(out_bits(t, &v, "v[1:0]"), "11");
}

#[test]
fn constants_x_is_x_and_z_drives_nothing() {
    let src = "module t (y, z, u, a);
        input a; output [2:0] y; output z; output u;
        assign y = 3'b1x0;
        assign z = 1'bz;
        assign u = a;
        assign u = 1'bz;
      endmodule";
    let m = map(src, "t").unwrap();
    let t = &m.modules[0];
    let v = eval(t, &[("a", 1)]);
    assert_eq!(out_bits(t, &v, "y[2:0]"), "1x0");
    // A z on the driven side drives nothing: z drives the bit undriven, a real driver wins.
    assert_eq!(out_bits(t, &v, "z"), "z");
    assert_eq!(out_bits(t, &v, "u"), "1");
}

#[test]
fn a_z_read_by_a_cell_input_stays_a_constant_z() {
    let src = "module t (y); output y; sky130_fd_sc_hd__inv_1 u (.A(1'bz), .Y(y)); endmodule";
    let m = map(src, "t").unwrap();
    let t = &m.modules[0];
    let has_z = t
        .nodes
        .iter()
        .any(|n| matches!(&n.op, Op::Const(b) if b.bits() == [Bit4::Z]));
    assert!(has_z);
}

#[test]
fn undriven_nets_are_a_disabled_tristate_of_x() {
    let src = "module t (y); output y; wire n;
        sky130_fd_sc_hd__inv_1 u (.A(n), .Y(y)); endmodule";
    let m = map(src, "t").unwrap();
    let t = &m.modules[0];
    let tri: Vec<_> = t
        .nodes
        .iter()
        .filter_map(|n| match n.op {
            Op::Tristate { en, d } => Some((en, d)),
            _ => None,
        })
        .collect();
    assert_eq!(tri.len(), 1);
    let konst = |s: SigId| {
        t.nodes
            .iter()
            .find(|n| n.out == s)
            .and_then(|n| match &n.op {
                Op::Const(b) => Some(b.bits().to_vec()),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(konst(tri[0].0), [Bit4::Zero]);
    assert_eq!(konst(tri[0].1), [Bit4::X]);
    // A net that nothing reads has no signal and no node.
    let src = "module t (a, y); input a; output y; wire dead; assign y = a; endmodule";
    let m = map(src, "t").unwrap();
    assert!(
        m.modules[0]
            .nodes
            .iter()
            .all(|n| !matches!(n.op, Op::Tristate { .. }))
    );
}

#[test]
fn supply_nets_are_constants() {
    let src = "module t (y); output y; supply1 vdd; assign y = vdd; endmodule";
    let m = map(src, "t").unwrap();
    let t = &m.modules[0];
    let v = eval(t, &[]);
    assert_eq!(out_bits(t, &v, "y"), "1");
}

// ---- hierarchy ----

/// A port that the stage `buffer` punched: an inner module has one more output port, a buffer copy
/// of another, and its instance reads it. The mapping takes it as plain wiring.
#[test]
fn an_extra_output_port_of_an_inner_module_is_wiring() {
    let src = "
module leaf (a, y, sc_hfn0);
  input a; output y; output sc_hfn0;
  assign y = a;
  sky130_fd_sc_hd__buf_1 g0 (.A(y), .X(sc_hfn0));
endmodule
module top (p, r);
  input p; output r;
  wire sc_hfn0;
  wire unused;
  leaf u (.a(p), .y(unused), .sc_hfn0(sc_hfn0));
  assign r = sc_hfn0;
endmodule";
    let m = map(src, "top").unwrap();
    assert_eq!(m.modules.len(), 3);
    assert_eq!(m.modules[m.top.index()].ports.len(), 2);
}

#[test]
fn module_instances_bind_by_name_and_by_position() {
    let src = "
module leaf (a, b, y);
  input [3:0] a; input b; output [3:0] y;
  assign y = a;
endmodule
module unused (x); input x; endmodule
module top (p, q, r, s);
  input [3:0] p; input q; output [3:0] r; output [3:0] s;
  leaf u1 (.a(p), .b(q), .y(r));
  leaf u2 (p, , s);
endmodule";
    let m = map(src, "top").unwrap();
    // `unused` is not reached.
    assert_eq!(m.modules.len(), 2);
    assert_eq!(m.modules[0].name, "leaf");
    assert_eq!(m.modules[1].name, "top");
    assert_eq!(m.top.index(), 1);
    let t = &m.modules[1];
    for i in &t.insts {
        assert!(matches!(i.target, InstTarget::Module(id) if id.index() == 0));
        let ports: Vec<&str> = i.conns.iter().map(|c| c.port.as_str()).collect();
        assert_eq!(ports, ["a[3:0]", "b", "y[3:0]"]);
    }
    // The unconnected input of u2 is an undriven net.
    assert!(t.nodes.iter().any(|n| matches!(n.op, Op::Tristate { .. })));
}

#[test]
fn a_recursive_hierarchy_is_refused_by_the_verifier() {
    let src = "module a (x); input x; a u (.x(x)); endmodule";
    let c = codes(map(src, "a"));
    assert!(c.contains(&"EQV0306".to_owned()), "{c:?}");
}

// ---- refusals ----

#[test]
fn every_refusal() {
    refused("module t (a); input a; endmodule", "nope", "EQV0401");
    refused(
        "module t (a); input a; endmodule module t (b); input b; endmodule",
        "t",
        "EQV0402",
    );
    refused(
        "module t (y); output y; assign y = ghost; endmodule",
        "t",
        "EQV0403",
    );
    refused(
        "module t (a); input a; wire a2; assign a2 = a; assign a2 = nope; endmodule",
        "t",
        "EQV0403",
    );
    refused(
        "module t (a); input [3:0] a; wire [2:0] a; endmodule",
        "t",
        "EQV0404",
    );
    refused("module t (a); endmodule", "t", "EQV0404");
    refused("module t (); input a; endmodule", "t", "EQV0404");
    refused(
        "module t (a, y); input [3:0] a; output y; assign y = a[4]; endmodule",
        "t",
        "EQV0406",
    );
    refused(
        "module t (a, y); input [3:0] a; output [1:0] y; assign y = a[0:1]; endmodule",
        "t",
        "EQV0406",
    );
    refused(
        "module t (a, y); input a; output y; assign y = a[0]; endmodule",
        "t",
        "EQV0406",
    );
    refused(
        "module t (a, y); input [3:0] a; output [1:0] y; assign y = a; endmodule",
        "t",
        "EQV0407",
    );
    refused(
        "module l (x); input [1:0] x; endmodule module t (a); input a; l u (.x(a)); endmodule",
        "t",
        "EQV0407",
    );
    refused(
        "module t (a, y); input a; output y; mystery u (.A(a), .Y(y)); endmodule",
        "t",
        "EQV0408",
    );
    refused(
        "module t (a, y); input a; output y; sky130_fd_sc_hd__inv_1 u (.A(a), .Q(y)); endmodule",
        "t",
        "EQV0409",
    );
    refused(
        "module t (a, y); input a; output y; sky130_fd_sc_hd__inv_1 u (a, y); endmodule",
        "t",
        "EQV0420",
    );
    refused(
        "module t (a, y); input a; output y; sky130_fd_sc_hd__inv_1 u (.A(a), .A(a), .Y(y)); endmodule",
        "t",
        "EQV0409",
    );
    refused(
        "module l (x); input x; endmodule module t (a); input a; l u (.z(a)); endmodule",
        "t",
        "EQV0409",
    );
    refused(
        "module t (a, y); input a; output y; sky130_fd_sc_hd__inv_1 u (.A(a), .Y(1'b0)); endmodule",
        "t",
        "EQV0411",
    );
    refused(
        "module t (a); input a; assign 1'b0 = a; endmodule",
        "t",
        "EQV0411",
    );
    refused(
        "module t (g, c); output g; input c; sky130_fd_sc_hd__dlclkp_1 u (.CLK(c), .GCLK(g)); endmodule",
        "t",
        "EQV0412",
    );
}

#[test]
fn two_drivers_of_one_net_bit_are_refused() {
    // Two cells.
    refused(
        "module t (a, y); input a; output y;
         sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(y));
         sky130_fd_sc_hd__inv_1 u2 (.A(a), .Y(y)); endmodule",
        "t",
        "EQV0410",
    );
    // A cell and an assign.
    refused(
        "module t (a, y); input a; output y;
         sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(y)); assign y = a; endmodule",
        "t",
        "EQV0410",
    );
    // Two assigns, in either order against a cell.
    refused(
        "module t (a, b, y); input a, b; output y; assign y = a; assign y = b; endmodule",
        "t",
        "EQV0410",
    );
    refused(
        "module t (a, y); input a; output y; assign y = a;
         sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(y)); endmodule",
        "t",
        "EQV0410",
    );
    // An input port driven inside.
    refused(
        "module t (a, b); input a, b; assign a = b; endmodule",
        "t",
        "EQV0410",
    );
    // A supply net driven.
    refused(
        "module t (a); input a; supply0 g; assign g = a; endmodule",
        "t",
        "EQV0410",
    );
    // One bit of a bus: the other bits are fine.
    refused(
        "module t (a, y); input a; output [1:0] y;
         sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(y[0]));
         sky130_fd_sc_hd__inv_1 u2 (.A(a), .Y(y[0])); endmodule",
        "t",
        "EQV0410",
    );
    map(
        "module t (a, y); input a; output [1:0] y;
         sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(y[0]));
         sky130_fd_sc_hd__inv_1 u2 (.A(a), .Y(y[1])); endmodule",
        "t",
    )
    .unwrap();
}

/// The names of the flops of `src` that `one_clock_shared` reports, with the polarity.
fn flop_names(src: &str) -> Vec<(Option<String>, bool)> {
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::ir::Edge;
    use sc_equiv_model::seq::{ClockSpec, Shared, clock_nets_with, one_clock_shared};
    let m = map(src, "t").unwrap();
    let rules = Rules::exact();
    let spec = ClockSpec::One {
        port: "clk".to_owned(),
        edge: Edge::Pos,
    };
    let nets = clock_nets_with(&m, &spec, &rules).unwrap();
    let mut b = AigBuilder::new();
    let e = one_clock_shared(&m, &nets, Encoding::Two, &rules, &mut b, &mut Shared::new()).unwrap();
    e.regs
        .iter()
        .flatten()
        .map(|r| (r.name.clone(), r.inverted))
        .collect()
}

#[test]
fn flops_are_named_after_the_net_bit_they_drive() {
    let names = flop_names(
        "module t (clk, rst_n, d, o); input clk, rst_n, d; output [1:0] o;
           wire [3:0] q; wire s;
           sky130_fd_sc_hd__dfrtp_1 f0 (.CLK(clk), .D(d), .RESET_B(rst_n), .Q(q[2]));
           sky130_fd_sc_hd__dfxbp_1 f1 (.CLK(clk), .D(d), .Q_N(q[1]));
           sky130_fd_sc_hd__dfrtp_1 f2 (.CLK(clk), .D(d), .RESET_B(rst_n), .Q(s));
           sky130_fd_sc_hd__dfrtp_1 f3 (.CLK(clk), .D(d), .RESET_B(rst_n));
           assign o = {q[2], q[1]}; endmodule",
    );
    let got: Vec<(Option<&str>, bool)> = names.iter().map(|(n, i)| (n.as_deref(), *i)).collect();
    assert_eq!(
        got,
        vec![
            (Some("q[2]"), false),
            (Some("q[1]"), true),
            (Some("s"), false),
            (Some("f3.IQ"), false),
        ]
    );
}

#[test]
fn flop_names_carry_the_instance_path() {
    let names = flop_names(
        "module sub (clk, d, o); input clk, d; output o; wire [1:0] r;
           sky130_fd_sc_hd__dfxtp_1 f (.CLK(clk), .D(d), .Q(r[1]));
           assign o = r[1]; endmodule
         module t (clk, d, o); input clk, d; output [1:0] o;
           sub u0 (.clk(clk), .d(d), .o(o[0]));
           sub u1 (.clk(clk), .d(d), .o(o[1])); endmodule",
    );
    let got: Vec<&str> = names.iter().filter_map(|(n, _)| n.as_deref()).collect();
    assert_eq!(got, vec!["u0.r[1]", "u1.r[1]"]);
}

// ---- the ibex netlist ----

/// The netlist named by `SC_IBEX_NETLIST`: the synthesis stage of ORFS for `ibex.minimal`
/// (`out/orfs-synth/ibex.minimal/netlist.v`, written by `cargo xtask bench timing`).
fn ibex_netlist() -> Option<String> {
    std::env::var_os("SC_IBEX_NETLIST")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .map(|p| p.display().to_string())
}

/// The top module and the clock port of the netlist of `SC_IBEX_NETLIST`, from `SC_IBEX_TOP`
/// and `SC_IBEX_CLOCK` (`ibex_minimal_synth` and `clk_i` for `ibex.minimal`). No default: a
/// netlist without them fails, so a netlist of another design is never read as ibex.
fn ibex_top_and_clock() -> (String, String) {
    let get = |name: &str| {
        std::env::var(name).unwrap_or_else(|_| {
            panic!("SC_IBEX_NETLIST is set, so {name} must name the top module or the clock port")
        })
    };
    (get("SC_IBEX_TOP"), get("SC_IBEX_CLOCK"))
}

// Check each source clock gate against the model, including any retained extra-pin instance.
// Return the numbers represented solely by gate nodes and by gate nodes plus instances.
fn gate_instances(
    source: &sc_verilog::model::Module<'_>,
    mapped: &Module,
    cells: &CellLib,
) -> (usize, usize) {
    let instances: HashMap<&str, _> = mapped.insts.iter().map(|i| (i.name.as_flat(), i)).collect();
    let mut retained = HashSet::new();
    let mut gate_only = 0;
    for inst in &source.insts {
        let Some(gate) = cells
            .get(source.text(inst.master))
            .and_then(|cell| cell.clock_gate.as_ref())
        else {
            continue;
        };
        let Conns::Named(conns) = &inst.conns else {
            panic!(
                "clock gate {} has positional connections",
                source.text(inst.name)
            );
        };
        let remaining: HashSet<&str> = conns
            .iter()
            .filter(|(_, expr)| expr.is_some())
            .map(|(pin, _)| source.text(*pin))
            .filter(|pin| *pin != gate.clock && *pin != gate.out)
            .collect();
        let has_extra = remaining
            .iter()
            .any(|pin| *pin != gate.enable && gate.test.as_deref() != Some(*pin));
        if has_extra {
            let mapped_inst = instances[source.text(inst.name)];
            let InstTarget::Cell(cell) = &mapped_inst.target else {
                panic!(
                    "clock gate {} did not retain its cell",
                    source.text(inst.name)
                );
            };
            assert_eq!(cell.name.as_ref(), source.text(inst.master));
            assert_eq!(
                mapped_inst
                    .conns
                    .iter()
                    .map(|c| c.port.as_str())
                    .collect::<HashSet<_>>(),
                remaining,
                "retained pins of {}",
                source.text(inst.name)
            );
            retained.insert(source.text(inst.name));
        } else {
            assert!(
                !instances.contains_key(source.text(inst.name)),
                "gate-only cell {} was retained",
                source.text(inst.name)
            );
            gate_only += 1;
        }
    }
    let black_boxes: HashSet<&str> = mapped
        .insts
        .iter()
        .filter(|i| matches!(i.target, InstTarget::Cell(_)))
        .map(|i| i.name.as_flat())
        .collect();
    assert_eq!(black_boxes, retained, "retained clock-gate cells");
    assert_eq!(mapped.clock_gates.len(), gate_only + retained.len());
    (gate_only, retained.len())
}

#[test]
fn gate_accounting_checks_gate_only_and_extra_pin_instances() {
    use sc_equiv_model::cells::{CellInfo, GatePins};

    let cells = CellLib::from_cells(vec![CellInfo {
        name: "gate".into(),
        pins: vec![
            ("CLK".into(), Dir::In),
            ("EN".into(), Dir::In),
            ("SIDE".into(), Dir::In),
            ("GCLK".into(), Dir::Out),
        ],
        inouts: Vec::new(),
        clock_gate: Some(GatePins {
            clock: "CLK".into(),
            enable: "EN".into(),
            test: None,
            out: "GCLK".into(),
        }),
    }]);
    let nl = parse(
        "module t (clk, en, side, g0, g1); input clk, en, side; output g0, g1;
         gate only (.CLK(clk), .EN(en), .GCLK(g0));
         gate extra (.CLK(clk), .EN(en), .SIDE(side), .GCLK(g1)); endmodule",
    );
    let model = map_netlist(&nl, "t", &cells).unwrap();
    let top = &model.modules[0];
    assert_eq!(gate_instances(&nl.modules[0], top, &cells), (1, 1));
    let port = |name: &str| {
        top.ports
            .iter()
            .find(|p| p.name.to_string() == name)
            .unwrap()
            .sig
    };
    assert_eq!(top.clock_gates.len(), 2);
    assert_eq!(
        (
            top.clock_gates[0].clk,
            top.clock_gates[0].en,
            top.clock_gates[0].gclk
        ),
        (port("clk"), port("en"), port("g0"))
    );
    assert_eq!(
        (
            top.clock_gates[1].clk,
            top.clock_gates[1].en,
            top.clock_gates[1].gclk
        ),
        (port("clk"), port("en"), port("g1"))
    );
    assert_eq!(top.insts.len(), 1);
    assert_eq!(top.insts[0].name.as_flat(), "extra");
    assert_eq!(
        top.insts[0]
            .conns
            .iter()
            .map(|c| (c.port.as_str(), c.sig))
            .collect::<HashSet<_>>(),
        HashSet::from([("EN", port("en")), ("SIDE", port("side"))])
    );
}

/// (cells, flops, clock gates, module instances) of one module.
type Row = (u64, u64, u64, Vec<String>);
fn expand(
    name: &str,
    rows: &HashMap<String, Row>,
    memo: &mut HashMap<String, (u64, u64, u64)>,
) -> (u64, u64, u64) {
    if let Some(t) = memo.get(name) {
        return *t;
    }
    let (c, f, g, kids) = &rows[name];
    let mut t = (*c, *f, *g);
    for k in kids {
        let kt = expand(k, rows, memo);
        t = (t.0 + kt.0, t.1 + kt.1, t.2 + kt.2);
    }
    memo.insert(name.to_owned(), t);
    t
}

#[test]
fn ibex_reads_to_a_verified_model_with_the_counts_of_the_netlist() {
    let Some(path) = ibex_netlist() else {
        assert!(
            std::env::var_os("SC_REQUIRE_IBEX_NETLIST").is_none(),
            "SC_REQUIRE_IBEX_NETLIST is set but SC_IBEX_NETLIST names no file \
             (out/orfs-synth/ibex.minimal/netlist.v)"
        );
        eprintln!("skipped: SC_IBEX_NETLIST names no file (out/orfs-synth/ibex.minimal/netlist.v)");
        return;
    };
    let bytes = std::fs::read(&path).unwrap();
    let (nl, _) = sc_verilog::read(&bytes, &path).unwrap();
    let l = lib();
    let (top, clock) = ibex_top_and_clock();
    let top = top.as_str();
    assert!(
        nl.modules.iter().any(|m| m.text(m.name) == top),
        "no {top} in {path}"
    );
    let model = map_netlist_with(&nl, top, &l.cells, &l.deps).unwrap();
    // The counts, from the parse model and the Liberty cells (not from the mapping).
    let gates: HashSet<&str> = l
        .liberty
        .cells
        .iter()
        .filter(|c| c.clock_gating_integrated_cell.is_some())
        .map(|c| c.name.as_str())
        .collect();
    let flops: HashSet<&str> = l
        .liberty
        .cells
        .iter()
        .filter(|c| c.seq.as_ref().is_some_and(|s| s.kind == SeqKind::Ff))
        .map(|c| c.name.as_str())
        .collect();
    let by_name: HashMap<&str, &sc_verilog::model::Module<'_>> =
        nl.modules.iter().map(|m| (m.text(m.name), m)).collect();
    // The modules the top reaches.
    let mut reach: HashSet<&str> = HashSet::new();
    let mut todo = vec![top];
    while let Some(n) = todo.pop() {
        if reach.insert(n) {
            for i in &by_name[n].insts {
                if by_name.contains_key(by_name[n].text(i.master)) {
                    todo.push(by_name[n].text(i.master));
                }
            }
        }
    }
    // The netlist modules come first; behind them one functional module for each distinct
    // library cell that has a function.
    let nmods = reach.len();
    let extra: Vec<&str> = model.modules[nmods..]
        .iter()
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(
        model.modules[..nmods]
            .iter()
            .map(|m| m.name.as_str())
            .collect::<HashSet<_>>(),
        reach
    );
    assert!(
        extra
            .iter()
            .all(|n| !by_name.contains_key(n) && l.cells.get(n).is_some()),
        "{extra:?}"
    );
    assert_eq!(extra.len(), extra.iter().collect::<HashSet<_>>().len());
    // A cell instance is a black box or an instance of a functional module.
    let cell_name = |t: &InstTarget| -> Option<String> {
        match t {
            InstTarget::Cell(c) => Some(c.name.to_string()),
            InstTarget::Module(id) if id.index() >= nmods => {
                Some(model.modules[id.index()].name.clone())
            }
            InstTarget::Module(_) => None,
        }
    };
    let (mut cells, mut ff, mut cg, mut subs, mut boxes) = (0, 0, 0, 0, 0);
    let mut gate_only_by_module = HashMap::new();
    for mm in &model.modules[..nmods] {
        let vm = by_name[mm.name.as_str()];
        let (gate_only, retained_gates) = gate_instances(vm, mm, &l.cells);
        gate_only_by_module.insert(mm.name.as_str(), gate_only);
        let want_cells = vm
            .insts
            .iter()
            .filter(|i| !by_name.contains_key(vm.text(i.master)))
            .count();
        let want_ff = vm
            .insts
            .iter()
            .filter(|i| flops.contains(vm.text(i.master)))
            .count();
        let want_cg = vm
            .insts
            .iter()
            .filter(|i| gates.contains(vm.text(i.master)))
            .count();
        let want_subs = vm.insts.len() - want_cells;
        let got_cells = mm
            .insts
            .iter()
            .filter(|i| cell_name(&i.target).is_some())
            .count();
        let got_ff = mm
            .insts
            .iter()
            .filter(|i| cell_name(&i.target).is_some_and(|n| flops.contains(n.as_str())))
            .count();
        let got_subs = mm
            .insts
            .iter()
            .filter(|i| matches!(i.target, InstTarget::Module(id) if id.index() < nmods))
            .count();
        assert_eq!(got_cells + gate_only, want_cells, "cells of {}", mm.name);
        assert_eq!(got_ff, want_ff, "flops of {}", mm.name);
        assert_eq!(mm.clock_gates.len(), want_cg, "clock gates of {}", mm.name);
        assert_eq!(got_subs, want_subs, "module instances of {}", mm.name);
        // Every flop is a functional module with a register.
        for i in &mm.insts {
            if let InstTarget::Module(id) = i.target
                && id.index() >= nmods
                && flops.contains(model.modules[id.index()].name.as_str())
            {
                assert_eq!(model.modules[id.index()].regs.len(), 1);
            }
        }
        boxes += retained_gates;
        cells += got_cells + gate_only;
        ff += got_ff;
        cg += mm.clock_gates.len();
        subs += got_subs;
    }
    eprintln!(
        "{} functional cell modules, none refused, {boxes} black boxes",
        extra.len()
    );
    // The totals of the design below the top, every instance counted (a module instantiated N
    // times counts N times: the semantics of `synth_area::design_totals`). Once from the
    // parse model and the Liberty cells, once from the mapped model; the two must agree on
    // cells, flops and clock gates. Pinned: these three expanded numbers, not the per-file
    // module counts.
    let mut parse_rows: HashMap<String, Row> = HashMap::new();
    for n in &reach {
        let vm = by_name[n];
        let kids: Vec<String> = vm
            .insts
            .iter()
            .filter(|i| by_name.contains_key(vm.text(i.master)))
            .map(|i| vm.text(i.master).to_owned())
            .collect();
        let own = |set: &HashSet<&str>| {
            vm.insts
                .iter()
                .filter(|i| set.contains(vm.text(i.master)))
                .count() as u64
        };
        let cells = (vm.insts.len() - kids.len()) as u64;
        parse_rows.insert((*n).to_owned(), (cells, own(&flops), own(&gates), kids));
    }
    let mut model_rows: HashMap<String, Row> = HashMap::new();
    for mm in &model.modules[..nmods] {
        let kids: Vec<String> = mm
            .insts
            .iter()
            .filter_map(|i| match i.target {
                InstTarget::Module(id) if id.index() < nmods => {
                    Some(model.modules[id.index()].name.clone())
                }
                _ => None,
            })
            .collect();
        let cells = mm
            .insts
            .iter()
            .filter(|i| cell_name(&i.target).is_some())
            .count() as u64
            + gate_only_by_module[mm.name.as_str()] as u64;
        let f = mm
            .insts
            .iter()
            .filter(|i| cell_name(&i.target).is_some_and(|n| flops.contains(n.as_str())))
            .count() as u64;
        model_rows.insert(
            mm.name.clone(),
            (cells, f, mm.clock_gates.len() as u64, kids),
        );
    }
    let expanded_parse = expand(top, &parse_rows, &mut HashMap::new());
    let expanded_model = expand(top, &model_rows, &mut HashMap::new());
    assert_eq!(
        expanded_model, expanded_parse,
        "expanded (cells, flops, clock gates)"
    );
    eprintln!("expanded (cells, flops, clock gates): {expanded_model:?}");
    eprintln!(
        "{} modules, {cells} cell instances ({ff} flops, {cg} clock gates), {subs} module instances",
        model.modules.len()
    );
    assert!(cells > 1000 && ff > 100);
    // The one-clock encoding accepts the model: every flop is one register on the clock of `SC_IBEX_CLOCK`.
    let rules = Rules::exact();
    let spec = sc_equiv_model::seq::ClockSpec::One {
        port: clock,
        edge: sc_equiv_model::ir::Edge::Pos,
    };
    let nets = sc_equiv_model::seq::clock_nets_with(&model, &spec, &rules).unwrap();
    let mut b = sc_equiv_model::aig::AigBuilder::new();
    sc_equiv_model::seq::one_clock(
        &model,
        &nets,
        sc_equiv_model::blast::Encoding::Two,
        &rules,
        &mut b,
    )
    .unwrap();
    let aig = b.finish().unwrap();
    // One latch for the stored bit of each flop.
    assert_eq!(aig.latches().len() as u64, expanded_model.1);
    eprintln!(
        "one-clock encoding: {} latches, {} inputs, {} and gates",
        aig.latches().len(),
        aig.num_inputs(),
        aig.num_ands()
    );
}

#[test]
fn bits_of_one_bus_may_feed_each_other_but_an_alias_loop_is_refused() {
    // The shape of ibex_core's `core_busy_o`: bits of an output bus copy other bits of it and
    // a cell reads one bit that another cell drives. No bit depends on itself.
    let src = "module t (a, b, c, o); input a, b, c; output [3:0] o;
      assign o[1] = o[3]; assign o[0] = o[2];
      sky130_fd_sc_hd__clkinv_1 g2 (.A(o[2]), .Y(o[3]));
      sky130_fd_sc_hd__or3_1 g3 (.A(a), .B(b), .C(c), .X(o[2]));
      endmodule";
    map(src, "t").unwrap();
    // Aliases of aliases are followed to the source.
    let src = "module t (a, y); input a; output [1:0] y; wire w, x;
      assign x = a; assign w = x; assign y = {w, x}; endmodule";
    let m = map(src, "t").unwrap();
    let t = &m.modules[0];
    let v = eval(t, &[("a", 1)]);
    assert_eq!(out_bits(t, &v, "y[1:0]"), "11");
    // A loop of copies is a combinational loop.
    let c = codes(map(
        "module t (y); output y; wire a, b; assign a = b; assign b = a; assign y = a; endmodule",
        "t",
    ));
    assert!(c.contains(&"EQV0303".to_owned()), "{c:?}");
}

#[test]
fn a_ring_through_a_three_state_enable_is_a_loop() {
    // Z drives the inverter that drives TE_B: the output reads its own enable.
    let src = "module t (a, y); input a; output y; wire n;
        sky130_fd_sc_hd__ebufn_1 u (.A(a), .TE_B(n), .Z(y));
        sky130_fd_sc_hd__inv_1 v (.A(y), .Y(n)); endmodule";
    let c = codes(map(src, "t"));
    assert!(c.contains(&"EQV0303".to_owned()), "{c:?}");
    // The table lists the enable among the dependencies of Z.
    let t = lib().deps.target("sky130_fd_sc_hd__ebufn_1");
    let mut z = t.deps.unwrap()["Z"].clone();
    z.sort();
    assert_eq!(z, ["A", "TE_B"]);
}

#[test]
fn every_x_literal_is_its_own_free_value() {
    let src = "module t (y); output y;
        sky130_fd_sc_hd__xor2_1 u (.A(1'bx), .B(1'bx), .X(y)); endmodule";
    let m = map(src, "t").unwrap();
    let t = &m.modules[0];
    let conns = &t.insts[0].conns;
    let sig = |p: &str| conns.iter().find(|c| c.port == p).unwrap().sig;
    assert_ne!(sig("A"), sig("B"));
    // Two different Const nodes, each x.
    let is_x = |s: SigId| {
        t.nodes
            .iter()
            .filter(|n| n.out == s)
            .all(|n| matches!(&n.op, Op::Const(b) if b.bits() == [Bit4::X]))
    };
    assert!(is_x(sig("A")) && is_x(sig("B")));
    // Constants without an x are still shared.
    let src = "module t (y, z); output y, z;
        sky130_fd_sc_hd__inv_1 u (.A(1'b0), .Y(y));
        sky130_fd_sc_hd__inv_1 w (.A(1'b0), .Y(z)); endmodule";
    let m = map(src, "t").unwrap();
    let c = &m.modules[0].insts;
    assert_eq!(c[0].conns[0].sig, c[1].conns[0].sig);
}

#[test]
fn ibex_flops_are_named_after_their_nets() {
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::ir::Edge;
    use sc_equiv_model::seq::{ClockSpec, Shared, clock_nets_with, one_clock_shared};
    let Some(path) = ibex_netlist() else {
        eprintln!("skipped: SC_IBEX_NETLIST names no file");
        return;
    };
    let bytes = std::fs::read(&path).unwrap();
    let (nl, _) = sc_verilog::read(&bytes, &path).unwrap();
    let l = lib();
    let rules = Rules::exact();
    let (top, clock) = ibex_top_and_clock();
    let m = map_netlist_with(&nl, &top, &l.cells, &l.deps).unwrap();
    let spec = ClockSpec::One {
        port: clock,
        edge: Edge::Pos,
    };
    let nets = clock_nets_with(&m, &spec, &rules).unwrap();
    let mut b = AigBuilder::new();
    let e = one_clock_shared(&m, &nets, Encoding::Two, &rules, &mut b, &mut Shared::new()).unwrap();
    let bits: Vec<_> = e.regs.iter().flatten().collect();
    let named: Vec<&str> = bits
        .iter()
        .filter_map(|r| r.name.as_deref())
        .filter(|n| n.rsplit_once('.').is_none_or(|(_, last)| last != "IQ"))
        .collect();
    let distinct: HashSet<&str> = named.iter().copied().collect();
    let inverted = bits.iter().filter(|r| r.inverted).count();
    let reg_suffix = named.iter().filter(|n| n.contains("_reg")).count();
    eprintln!(
        "flop bits {}, named after a net {}, distinct {}, inverted {}, with _reg {}",
        bits.len(),
        named.len(),
        distinct.len(),
        inverted,
        reg_suffix
    );
    assert_eq!(named.len(), bits.len());
    assert_eq!(distinct.len(), named.len());
}

/// Encodes `src` (top `t`, no clock) and returns the bits of output `port` (bit 0 first) at
/// every assignment of the inputs (input bits in port order, bit 0 first; step `i` sets input
/// bit `k` to bit `k` of `i`).
fn encode_and_eval(src: &str, port: &str, inputs: u32) -> Vec<Vec<bool>> {
    use sc_equiv_model::aig::{AigBuilder, Trace, eval};
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    let m = map(src, "t").unwrap();
    let rules = Rules::exact();
    let nets = clock_nets_with(&m, &ClockSpec::None, &rules).unwrap();
    let mut b = AigBuilder::new();
    let enc = one_clock(
        &m,
        &nets,
        sc_equiv_model::blast::Encoding::Two,
        &rules,
        &mut b,
    )
    .unwrap();
    let aig = b.finish().unwrap();
    let o = m.modules[m.top.index()]
        .ports
        .iter()
        .find(|p| p.name.to_string() == port)
        .unwrap()
        .sig;
    let steps: Vec<Vec<bool>> = (0..1u32 << inputs)
        .map(|i| (0..inputs).map(|k| i >> k & 1 == 1).collect())
        .collect();
    let ev = eval(
        &aig,
        &Trace {
            init: Vec::new(),
            steps: steps.clone(),
        },
    );
    (0..steps.len())
        .map(|t| enc.sigs[&o].iter().map(|l| ev.value(t, l.v)).collect())
        .collect()
}

/// A cell that reads one bit of a bus and drives another bit of it makes a cycle of words
/// (bus, slice, cell, concatenation) but not of bits: the encoding orders the bits.
#[test]
fn bits_of_one_bus_that_feed_each_other_through_a_cell_encode() {
    // The shape of ibex_core's `core_busy_o`: o[3] = !o[2], o[1] = o[3], o[0] = o[2].
    let src = "module t (a, b, c, o); input a, b, c; output [3:0] o;
      assign o[1] = o[3]; assign o[0] = o[2];
      sky130_fd_sc_hd__clkinv_1 g2 (.A(o[2]), .Y(o[3]));
      sky130_fd_sc_hd__or3_1 g3 (.A(a), .B(b), .C(c), .X(o[2]));
      endmodule";
    for (i, got) in encode_and_eval(src, "o[3:0]", 3).iter().enumerate() {
        let x = i != 0;
        assert_eq!(got, &[x, !x, x, !x], "o at inputs {i:03b}");
    }
    // The bit a cell reads sits inside a run of the bus copied from another bus: o[5] = !o[3]
    // = !a[2] and o[0] = o[5].
    let src = "module t (a, o); input [3:0] a; output [5:0] o;
      assign o[4:1] = a;
      sky130_fd_sc_hd__inv_1 g5 (.A(o[3]), .Y(o[5]));
      sky130_fd_sc_hd__buf_1 g0 (.A(o[5]), .X(o[0]));
      endmodule";
    for (i, got) in encode_and_eval(src, "o[5:0]", 4).iter().enumerate() {
        let a: Vec<bool> = (0..4).map(|k| i >> k & 1 == 1).collect();
        let want = [!a[2], a[0], a[1], a[2], a[3], !a[2]];
        assert_eq!(got, &want, "o at a = {i:04b}");
    }
    // Through a slice of a slice: the child reads bit 1 of the port that the parent binds to
    // o[2:1], so o[3] = !o[2] = !a[1] and o[0] = o[3].
    let src = "module c (i, y); input [1:0] i; output y;
      sky130_fd_sc_hd__inv_1 g (.A(i[1]), .Y(y)); endmodule
      module t (a, o); input [1:0] a; output [3:0] o;
      assign o[2:1] = a;
      c u (.i(o[2:1]), .y(o[3]));
      sky130_fd_sc_hd__buf_1 g0 (.A(o[3]), .X(o[0]));
      endmodule";
    for (i, got) in encode_and_eval(src, "o[3:0]", 2).iter().enumerate() {
        let a: Vec<bool> = (0..2).map(|k| i >> k & 1 == 1).collect();
        assert_eq!(got, &[!a[1], a[0], a[1], !a[1]], "o at a = {i:02b}");
    }
    // A slice whose bits come from different sources: the child copies o[3:2] to z, where
    // o[2] is a bit inside the input bus `a` and o[3] the output of a cell on the cycle of `o`.
    // The copy reads the whole port, so it reads the rewritten slice. z[0] = o[2] = a[1] and
    // z[1] = o[3] = !o[1] = !b.
    let src = "module c (i, y); input [1:0] i; output [1:0] y; assign y = i; endmodule
      module t (a, b, z, o); input [1:0] a; input b; output [1:0] z; output [3:0] o;
      assign o[2] = a[1]; assign o[1] = b;
      sky130_fd_sc_hd__inv_1 g (.A(o[1]), .Y(o[3]));
      sky130_fd_sc_hd__buf_1 h (.A(o[3]), .X(o[0]));
      c u (.i(o[3:2]), .y(z));
      endmodule";
    for (i, got) in encode_and_eval(src, "z[1:0]", 3).iter().enumerate() {
        let (a1, b) = (i >> 1 & 1 == 1, i >> 2 & 1 == 1);
        assert_eq!(got, &[a1, !b], "z at a, b = {i:03b}");
    }
}

/// The rewrite of the slices keeps a real loop: the output of a register with an
/// asynchronous reset reaches its own reset through a bus (register output, concatenation,
/// slice, inverter, reset), and the encoding names the register.
#[test]
fn a_reset_loop_through_a_bus_is_still_a_reset_loop() {
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::ir::Edge;
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    let src = "module t (clk, d, o); input clk, d; output [1:0] o;
      sky130_fd_sc_hd__dfrtp_1 r (.CLK(clk), .D(d), .RESET_B(o[1]), .Q(o[0]));
      sky130_fd_sc_hd__inv_1 g (.A(o[0]), .Y(o[1]));
      endmodule";
    let m = map(src, "t").unwrap();
    let rules = Rules::exact();
    let spec = ClockSpec::One {
        port: "clk".into(),
        edge: Edge::Pos,
    };
    let nets = clock_nets_with(&m, &spec, &rules).unwrap();
    let mut b = AigBuilder::new();
    let d = one_clock(
        &m,
        &nets,
        sc_equiv_model::blast::Encoding::Two,
        &rules,
        &mut b,
    )
    .expect_err("a reset loop");
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "EQV0322", "{d:?}");
    assert!(d[0].message.contains("instance `r`"), "{}", d[0].message);
}

#[test]
fn a_flop_instance_named_after_its_register_names_the_flop() {
    // Synthesis names a flop `<register>_reg[<bit>]` and may name its output net after the port
    // it drives. The instance name wins, and it names the stored value, so a flop read only
    // through `Q_N` is not inverted. A flop without the `_reg` form keeps its net name.
    let names = flop_names(
        "module sub (clk, d, rd_o, n_o); input clk, d; output [1:0] rd_o; output n_o;
           sky130_fd_sc_hd__dfxtp_1 \\rdata_q_reg[1] (.CLK(clk), .D(d), .Q(rd_o[1]));
           sky130_fd_sc_hd__dfxbp_1 st_reg (.CLK(clk), .D(d), .Q_N(n_o));
           sky130_fd_sc_hd__dfxtp_1 f0 (.CLK(clk), .D(d), .Q(rd_o[0])); endmodule
         module t (clk, d, o, n); input clk, d; output [1:0] o; output n;
           sub u0 (.clk(clk), .d(d), .rd_o(o), .n_o(n)); endmodule",
    );
    let got: Vec<(Option<&str>, bool)> = names.iter().map(|(n, i)| (n.as_deref(), *i)).collect();
    assert_eq!(
        got,
        vec![
            (Some("u0.rdata_q_reg[1]"), false),
            (Some("u0.st_reg"), false),
            (Some("u0.rd_o[0]"), false),
        ]
    );
}

// ---- buses of cells without a function (memory views) ----------------------------------------

/// A memory view whose bus `d` has the type group `ty` (the body of `type (t) { .. }`).
fn mem_lib(ty: &str) -> String {
    format!(
        "library (mem) {{
  type (t) {{ base_type : array; data_type : bit; {ty} }}
  cell (MEM) {{
    pin (clk) {{ direction : input; clock : true; }}
    pin (en) {{ direction : input; }}
    bus (d) {{ bus_type : t; direction : input; }}
  }}
}}"
    )
}

/// The first diagnostic of `code` from mapping `src` with the Liberty text `lib`.
fn mem_refusal(lib: &str, src: &str, code: &str) -> String {
    let (liberty, _) = sc_liberty::read(lib.as_bytes(), "mem.lib").unwrap();
    let cells = from_liberty(&liberty).unwrap();
    let deps = CellDeps::from_liberty(&liberty);
    let d = map_netlist_with(&parse(src), "top", &cells, &deps).expect_err("a refusal");
    d.iter()
        .find(|d| d.code().as_str() == code)
        .unwrap_or_else(|| panic!("{code} not in {d:?}"))
        .message
        .clone()
}

const MEM_BY_BITS: &str = "module top (clk, a, b);
  input clk, a, b;
  MEM m (.clk(clk), .en(a), .\\d[0] (a), .\\d[1] (b));
endmodule
";

#[test]
fn a_bus_of_a_huge_width_bound_by_bits_is_refused_without_allocating() {
    // Two bits bound of a bus of 2e9: the width is refused before anything is sized by it.
    let lib = mem_lib("bit_width : 2000000000; bit_from : 1999999999; bit_to : 0;");
    let msg = mem_refusal(&lib, MEM_BY_BITS, "EQV0415");
    assert!(
        msg.contains("pin `d`: the bus of the cell has 2000000000 bits, more than 16777216"),
        "{msg}"
    );
}

#[test]
fn a_bus_type_that_does_not_number_its_members_is_eqv0349() {
    for (ty, why) in [
        (
            "bit_width : 4; bit_from : 1; bit_to : 0;",
            "`bit_width` of the type `t` is 4, but `bit_from` 1 and `bit_to` 0 give 2",
        ),
        ("bit_width : 1;", "the type `t` has no `bit_from`"),
        (
            "bit_width : 2; bit_from : 1;",
            "the type `t` has no `bit_to`",
        ),
        (
            "bit_from : 1.5; bit_to : 0;",
            "`bit_from` of the type `t` is 1.5",
        ),
        (
            "bit_from : 0; bit_to : 1; downto : true;",
            "has `downto : true`, but `bit_from` 0 is below `bit_to` 1",
        ),
        (
            "bit_from : 1; bit_to : 0; downto : false;",
            "has `downto : false`, but `bit_from` 1 is above `bit_to` 0",
        ),
    ] {
        let msg = mem_refusal(&mem_lib(ty), MEM_BY_BITS, "EQV0349");
        assert!(msg.contains(why), "{ty}: {msg}");
        // Bound whole, the same refusal.
        let whole = "module top (clk, a, b);
  input clk, a, b;
  MEM m (.clk(clk), .en(a), .d({a, b}));
endmodule
";
        let msg = mem_refusal(&mem_lib(ty), whole, "EQV0349");
        assert!(msg.contains(why), "{ty}: {msg}");
    }
}

#[test]
fn a_scalar_pin_bound_as_a_bit_is_eqv0409() {
    let lib = mem_lib("bit_width : 2; bit_from : 1; bit_to : 0;");
    let src = "module top (clk, a, b);
  input clk, a, b;
  MEM m (.clk(clk), .\\en[0] (a), .d({a, b}));
endmodule
";
    let msg = mem_refusal(&lib, src, "EQV0409");
    assert!(
        msg.contains("pin `en`: the pin is no bus of the cell, so it has no bits to bind"),
        "{msg}"
    );
}

/// The one refusal of the module `src` after `edit` changed its parse model.
fn refusal_after(src: &str, edit: impl FnOnce(&mut Netlist<'_>)) -> (String, String) {
    let mut nl = parse(src);
    edit(&mut nl);
    let d = map_netlist(&nl, "top", &CellLib::from_cells(Vec::new())).expect_err("a refusal");
    assert_eq!(d.len(), 1, "{d:?}");
    (d[0].code().as_str().to_owned(), d[0].message.clone())
}

#[test]
fn a_net_or_an_expression_over_the_width_limit_is_eqv0419() {
    // The reader takes at most 2^20 bits for a range or a replication, so the test widens them
    // in the parse model.
    let (code, msg) = refusal_after("module top (); wire [1:0] w; endmodule", |nl| {
        nl.modules[0].decls[0].range = Some((16_777_216, 0));
    });
    assert_eq!(code, "EQV0419");
    assert_eq!(
        msg,
        "module `top`: net `w` has 16777217 bits, more than 16777216"
    );
    let src = "module top (a, y); input a; output y; assign y = {2{a}}; endmodule";
    let (code, msg) = refusal_after(src, |nl| {
        let Expr::Repl(n, _) = &mut nl.modules[0].assigns[0].rhs else {
            panic!("{:?}", nl.modules[0].assigns[0].rhs)
        };
        *n = 16_777_217;
    });
    assert_eq!(code, "EQV0419");
    assert!(
        msg.contains("`top`") && msg.contains("the expression is wider than 16777216 bits"),
        "{msg}"
    );
}

#[test]
fn a_library_cell_bound_by_position_is_eqv0420() {
    let lib = mem_lib("bit_width : 2; bit_from : 1; bit_to : 0;");
    let src = "module top (clk, a); input clk, a; MEM m (clk, a); endmodule";
    let msg = mem_refusal(&lib, src, "EQV0420");
    assert!(
        msg.contains("`m`") && msg.contains("a library cell is bound by pin name, not by position"),
        "{msg}"
    );
}

// ---- wires: `inout` ports and pins, the drive and the loads of a pad wire ----

fn pad_lib() -> CellLib {
    use sc_equiv_model::cells::CellInfo;
    CellLib::from_cells(vec![
        CellInfo {
            name: "PAD".into(),
            pins: vec![("C".into(), Dir::Out), ("I".into(), Dir::In)],
            inouts: vec!["PAD".into()],
            clock_gate: None,
        },
        CellInfo {
            name: "BUF".into(),
            pins: vec![("A".into(), Dir::In), ("Y".into(), Dir::Out)],
            inouts: Vec::new(),
            clock_gate: None,
        },
    ])
}

const PADS: &str = "module ring (a, i, y); inout a; input i; output y; wire c;
  PAD pad (.PAD(a), .C(c), .I(i));
  BUF bf (.A(a), .Y(y));
endmodule
module top (p, i, y); inout p; input i; output y;
  ring r (.a(p), .i(i), .y(y));
endmodule
";

#[test]
fn a_wire_port_and_pin_make_one_wire_with_its_driver_and_load() {
    use sc_equiv_model::ir::WireMember as M;
    let m = map_netlist(&parse(PADS), "top", &pad_lib()).unwrap();
    // The ring is module 1 (file order of the modules the top reaches: ring, top).
    let ring = m.modules.iter().position(|x| x.name == "ring").unwrap();
    let top = m.modules.iter().position(|x| x.name == "top").unwrap();
    let w = &m.wires[&u32::try_from(ring).unwrap()];
    assert_eq!(w.len(), 1, "the net `c` is no wire: only the pad wire");
    let pad = m.modules[ring]
        .insts
        .iter()
        .position(|i| i.name.as_flat() == "pad")
        .unwrap();
    let buf = m.modules[ring]
        .insts
        .iter()
        .position(|i| i.name.as_flat() == "bf")
        .unwrap();
    let (pad, buf) = (u32::try_from(pad).unwrap(), u32::try_from(buf).unwrap());
    let mut got = w[0].members.clone();
    got.sort();
    let mut want = vec![
        M::Port {
            name: "a".into(),
            bit: 0,
        },
        M::Pin {
            inst: pad,
            pin: "PAD".into(),
            bit: 0,
        },
        M::Load {
            inst: buf,
            pin: "A".into(),
            bit: 0,
        },
    ];
    want.sort();
    assert_eq!(got, want);
    // The wire of the top holds the port and the pin of the instance `r`.
    let t = &m.wires[&u32::try_from(top).unwrap()];
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].members.len(), 2);
    // No model port for the wire, and the load pin is not a connection.
    assert!(
        m.modules[ring]
            .ports
            .iter()
            .all(|p| p.name.to_string() != "a")
    );
    let buf_inst = &m.modules[ring].insts[buf as usize];
    assert!(
        buf_inst.conns.iter().all(|c| c.port != "A"),
        "{:?}",
        buf_inst.conns
    );
    assert!(buf_inst.conns.iter().any(|c| c.port == "Y"));
}

#[test]
fn a_cell_output_on_a_wire_is_a_drive() {
    use sc_equiv_model::ir::WireMember as M;
    let src = "module top (p); inout p;
  PAD pad (.PAD(p));
  BUF drv (.Y(p));
endmodule
";
    let m = map_netlist(&parse(src), "top", &pad_lib()).unwrap();
    let w = &m.wires[&0];
    assert!(
        w[0].members
            .iter()
            .any(|x| matches!(x, M::Drive { pin, bit: 0, .. } if pin == "Y")),
        "{w:?}"
    );
    let drv = m.modules[0]
        .insts
        .iter()
        .find(|i| i.name.as_flat() == "drv")
        .unwrap();
    assert!(
        drv.conns.iter().any(|c| c.port == "Y"),
        "a driver stays a connection"
    );
}

#[test]
fn a_bus_wire_has_one_wire_for_each_bit_with_the_bit_of_the_pin() {
    use sc_equiv_model::ir::WireMember as M;
    let src = "module top (p); inout [1:0] p;
  PAD pad0 (.PAD(p[0]));
  PAD pad1 (.PAD(p[1]));
endmodule
";
    let m = map_netlist(&parse(src), "top", &pad_lib()).unwrap();
    let w = &m.wires[&0];
    assert_eq!(w.len(), 2);
    for (k, wire) in w.iter().enumerate() {
        let k = u32::try_from(k).unwrap();
        assert!(
            wire.members.contains(&M::Port {
                name: "p".into(),
                bit: k
            }),
            "{wire:?}"
        );
        assert!(
            wire.members
                .iter()
                .any(|x| matches!(x, M::Pin { bit: 0, .. })),
            "{wire:?}"
        );
    }
}

#[test]
fn logic_on_a_wire_is_eqv0416() {
    let lib = pad_lib();
    for src in [
        "module top (p, y); inout p; output y; PAD pad (.PAD(p)); assign y = p; endmodule",
        "module s (a, y); input a; output y; assign y = a; endmodule
         module top (p, y); inout p; output y; PAD pad (.PAD(p)); s u (.a(p), .y(y)); endmodule",
    ] {
        let e = map_netlist(&parse(src), "top", &lib).unwrap_err();
        assert!(
            e.iter().any(|d| d.code().as_str() == "EQV0416"),
            "{e:?}\n{src}"
        );
    }
}

#[test]
fn a_clock_gate_with_a_pin_on_a_wire_is_eqv0416() {
    // Without the refusal the test enable would read as 0.
    let mut cells = pad_lib().cells().to_vec();
    let pin = |n: &str, d: Dir| (n.to_owned(), d);
    cells.push(sc_equiv_model::cells::CellInfo {
        name: "ICG".into(),
        pins: vec![
            pin("CK", Dir::In),
            pin("EN", Dir::In),
            pin("TE", Dir::In),
            pin("G", Dir::Out),
        ],
        inouts: Vec::new(),
        clock_gate: Some(sc_equiv_model::cells::GatePins {
            clock: "CK".into(),
            enable: "EN".into(),
            test: Some("TE".into()),
            out: "G".into(),
        }),
    });
    let src = "module top (p, c, e, y); inout p; input c, e; output y; PAD pad (.PAD(p));
        ICG g (.CK(c), .EN(e), .TE(p), .G(y)); endmodule";
    let e = map_netlist(&parse(src), "top", &CellLib::from_cells(cells)).unwrap_err();
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0].code().as_str(), "EQV0416");
    assert!(e[0].message.contains("instance `g` of `ICG`"), "{e:?}");
}

#[test]
fn a_load_pin_with_wire_and_other_bits_is_eqv0417() {
    use sc_equiv_model::cells::CellInfo;
    let mut cells = vec![CellInfo {
        name: "PAD".into(),
        pins: Vec::new(),
        inouts: vec!["PAD".into()],
        clock_gate: None,
    }];
    cells.push(CellInfo {
        name: "TWO".into(),
        pins: vec![("A".into(), Dir::In)],
        inouts: Vec::new(),
        clock_gate: None,
    });
    let lib = CellLib::from_cells(cells);
    let src =
        "module top (p, a); inout p; input a; PAD pad (.PAD(p)); TWO t (.A({p, a})); endmodule";
    let e = map_netlist(&parse(src), "top", &lib).unwrap_err();
    let d = e
        .iter()
        .find(|d| d.code().as_str() == "EQV0417")
        .expect("EQV0417");
    assert!(
        d.message.contains("instance `t` of `TWO`, pin `A`"),
        "{}",
        d.message
    );
}

// ---- an inout bus pin: one bit numbering for the whole pin and for its bits ----

fn pad_bus_lib(ty: &str) -> CellLib {
    let text = format!(
        "library (pads) {{
  type (t) {{ base_type : array; data_type : bit; {ty} }}
  cell (PADB) {{
    pin (I) {{ direction : input; }}
    bus (PAD) {{ bus_type : t; direction : inout; }}
  }}
}}"
    );
    let (liberty, _) = sc_liberty::read(text.as_bytes(), "pads.lib").unwrap();
    from_liberty(&liberty).unwrap()
}

fn pad_bus_pins(lib: &CellLib, src: &str) -> Vec<Vec<(String, u32)>> {
    use sc_equiv_model::ir::WireMember as M;
    let m = map_netlist(&parse(src), "top", lib).unwrap_or_else(|d| panic!("{d:?}"));
    m.wires[&0]
        .iter()
        .map(|w| {
            let mut v: Vec<(String, u32)> = w
                .members
                .iter()
                .filter_map(|x| match x {
                    M::Pin { pin, bit, .. } => Some((pin.clone(), *bit)),
                    _ => None,
                })
                .collect();
            v.sort();
            v
        })
        .collect()
}

#[test]
fn the_bits_of_an_inout_bus_pin_have_one_numbering_whole_or_by_bits() {
    // The members run up (`[0:3]`) or from another start (`[8:11]`) and down: the declared
    // first member is the most significant bit of the pin, the last the least significant.
    for (ty, first, step) in [
        (
            "bit_width : 4; bit_from : 0; bit_to : 3; downto : false;",
            0i32,
            1i32,
        ),
        (
            "bit_width : 4; bit_from : 8; bit_to : 11; downto : false;",
            8,
            1,
        ),
        (
            "bit_width : 4; bit_from : 3; bit_to : 0; downto : true;",
            3,
            -1,
        ),
    ] {
        let lib = pad_bus_lib(ty);
        let whole = "module top (i, p); input i; inout [3:0] p; PADB u (.I(i), .PAD(p)); endmodule";
        // `.PAD[k] (p[..])`: the first declared member takes the most significant bit.
        let bits: Vec<String> = (0..4)
            .map(|n| format!(".\\PAD[{}] (p[{}])", first + step * n, 3 - n))
            .collect();
        let by_bits = format!(
            "module top (i, p); input i; inout [3:0] p; PADB u (.I(i), {}); endmodule",
            bits.join(", ")
        );
        let a = pad_bus_pins(&lib, whole);
        let b = pad_bus_pins(&lib, &by_bits);
        assert_eq!(a, b, "{ty}");
        // The wire of `p[k]` has bit `k` of the pin.
        for (k, w) in a.iter().enumerate() {
            assert_eq!(
                w,
                &vec![("PAD".to_owned(), u32::try_from(k).unwrap())],
                "{ty}"
            );
        }
    }
}

#[test]
fn a_constant_on_an_inout_pin_is_eqv0418() {
    let lib = pad_lib();
    for src in [
        "module top (i); input i; PAD pad (.I(i), .PAD(1'b0)); endmodule",
        "module top (p, i); inout p; input i; PAD pad (.I(i), .PAD({p, 1'b1})); endmodule",
    ] {
        let e = map_netlist(&parse(src), "top", &lib);
        let d = e.expect_err("a refusal");
        let hit = d.iter().find(|d| d.code().as_str() == "EQV0418");
        assert!(hit.is_some(), "{d:?}\n{src}");
        assert!(
            hit.unwrap()
                .message
                .contains("instance `pad` of `PAD`, pin `PAD`"),
            "{}",
            hit.unwrap().message
        );
    }
}

#[test]
fn a_module_instance_named_with_a_path_is_read_as_that_path() {
    let src = PADS.replace("ring r (", "ring \\u1/u2  (");
    let m = map_netlist(&parse(&src), "top", &pad_lib()).unwrap();
    let top = m.modules.iter().find(|x| x.name == "top").unwrap();
    let inst = &top.insts[0];
    assert_eq!(inst.name.segments().collect::<Vec<_>>(), ["u1", "u2"]);
}

#[test]
fn an_instance_name_with_an_empty_part_is_eqv0354() {
    for bad in ["\\a//b ", "\\/a ", "\\a/ "] {
        let src = PADS.replace("ring r (", &format!("ring {bad} ("));
        let d = map_netlist(&parse(&src), "top", &pad_lib()).unwrap_err();
        assert!(
            d.iter().any(|d| d.code().as_str() == "EQV0354"
                && d.message.contains(bad.trim_start_matches('\\').trim_end())),
            "{bad}: {d:?}"
        );
    }
}
