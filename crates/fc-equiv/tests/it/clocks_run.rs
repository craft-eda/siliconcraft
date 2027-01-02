//! Netlist runs with several clocks: recorded gold `net_clk_*` against hand-written Sky130 netlists
//! (needs `SC_SKY130_HD`, set by `nix develop`), right ones and ones with a register on a wrong clock, a
//! wrong edge or a wrong reset.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::Path;

use crate::common::{accepted, checker, netlist_job, no_runner};
use craft_api::diag::Severity;
use fc_equiv::model::ir::{Edge, Level};
use fc_equiv::model::seq::{ClockPort, ClockSpec};
use fc_equiv::run::{NetlistJob, Report, run_netlist};
use fc_equiv::testing::{FakeMeter, FakeRunner};
use fc_equiv::verdict::{BitStatus, RunStatus};

/// A gold design with the ports of its clocks and resets (all active low).
struct Gold {
    name: &'static str,
    clocks: &'static [&'static str],
    resets: &'static [&'static str],
}

const SYNC: Gold = Gold {
    name: "net_clk_sync",
    clocks: &["clk_a", "clk_b"],
    resets: &[],
};
const HALF: Gold = Gold {
    name: "net_clk_half",
    clocks: &["clk_i"],
    resets: &["rst_ni"],
};
const DOMAINS: Gold = Gold {
    name: "net_clk_domains",
    clocks: &["clk_a", "clk_b"],
    resets: &["rst_an", "rst_bn"],
};
const FIFO: Gold = Gold {
    name: "net_clk_fifo",
    clocks: &["w_clk", "r_clk"],
    resets: &["w_rst_n", "r_rst_n"],
};

fn job(d: &Path, gold: &Gold, text: &str) -> NetlistJob {
    let mut j = netlist_job(d, gold.name, text);
    let port = |p: &&str| ClockPort {
        port: (*p).to_owned(),
        pos: true,
        neg: true,
    };
    j.clock = ClockSpec::Several(gold.clocks.iter().map(port).collect());
    let reset = |r: &&str| ((*r).to_owned(), Level::Low);
    j.resets = gold.resets.iter().map(reset).collect();
    j
}

fn message(r: &Report, code: &str) -> String {
    let found = r.diagnostics.iter().find(|d| d.code().as_str() == code);
    found
        .unwrap_or_else(|| panic!("no {code}: {:?}", r.diagnostics))
        .message
        .clone()
}

/// Runs a right netlist, which has to be equivalent.
fn proved(gold: &Gold, text: &str) -> (tempfile::TempDir, Report) {
    let d = tempfile::tempdir().unwrap();
    let meter = FakeMeter::open();
    let r = run_netlist(&job(d.path(), gold, text), &checker(), &meter);
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
    let notes = r.diagnostics.iter().all(|d| d.severity() == Severity::Note);
    assert!(notes, "{:?}", r.diagnostics);
    assert!(accepted(d.path()));
    (d, r)
}

/// Runs a right netlist, which has to be equivalent, and gives the notes about the clocks and the reset
/// phase and the verdict file.
fn equivalent(gold: &Gold, text: &str) -> (String, String, String) {
    let (d, r) = proved(gold, text);
    let verdict = std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap();
    (message(&r, "EQV0040"), message(&r, "EQV0041"), verdict)
}

/// Runs a wrong netlist, which has to be `different`, and gives the clock edges of the first trace and
/// its waveform.
fn different(gold: &Gold, text: &str) -> (String, String) {
    let d = tempfile::tempdir().unwrap();
    let meter = FakeMeter::open();
    let r = run_netlist(&job(d.path(), gold, text), &no_runner(), &meter);
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Different, "{:?}", r.diagnostics);
    let bits = r.verdict.bits().iter();
    let first = { bits }
        .position(|b| b.status == BitStatus::Different)
        .unwrap();
    let file = |ext: &str| {
        let path = d.path().join(format!("equiv/cex/b{first}.{ext}"));
        std::fs::read_to_string(path).unwrap()
    };
    (file("clocks"), file("vcd"))
}

const SYNC_NET: &str = "module net_clk_sync (clk_a, clk_b, d_i, q_o);
  input clk_a, clk_b, d_i;
  output q_o;
  wire a, b;
  sky130_fd_sc_hd__dfxtp_1 src_q_reg (.CLK(clk_a), .D(d_i), .Q(a));
  sky130_fd_sc_hd__dfxtp_1 s1_q_reg (.CLK(clk_b), .D(a), .Q(b));
  sky130_fd_sc_hd__dfxtp_1 s2_q_reg (.CLK(clk_b), .D(b), .Q(q_o));
endmodule
";

#[test]
fn a_synchroniser_is_proved_for_every_order_of_its_clocks() {
    let (clocks, reset, verdict) = equivalent(&SYNC, SYNC_NET);
    assert_eq!(
        clocks,
        "a step is any set of these clock edges, in every order: posedge clk_a, posedge clk_b"
    );
    assert_eq!(
        reset,
        "the register map holds when each clock edge comes this often in the reset phase, in any \
         order: posedge clk_a 0, posedge clk_b 0; the run assumes 1 of each"
    );
    assert!(
        verdict.contains(r#""clocks":[{"edge":"posedge clk_a","reset_edges":0}"#),
        "{verdict}"
    );
}

/// Each flop on the other clock, the two clocks swapped, and a flop on the falling edge: a run of the
/// clocks shows it. The files of the trace name the edges.
#[test]
fn a_flop_of_a_synchroniser_on_a_wrong_clock_is_different() {
    let on = |cell: &str, clk: &str| {
        let line = SYNC_NET.lines().find(|l| l.contains(cell)).unwrap();
        let other = line.replace("clk_a", clk).replace("clk_b", clk);
        SYNC_NET.replace(line, &other)
    };
    for (cell, clk) in [("src_q", "clk_b"), ("s1_q", "clk_a"), ("s2_q", "clk_a")] {
        let (edges, wave) = different(&SYNC, &on(cell, clk));
        assert!(edges.starts_with("step 0: "), "{edges}");
        assert!(edges.contains("posedge clk_a") && edges.contains("posedge clk_b"));
        assert!(!edges.contains("negedge"), "{edges}");
        for name in ["clock.posedge_clk_a", "clock.posedge_clk_b", "in.d_i"] {
            assert!(wave.contains(name), "{wave}");
        }
        assert!(!wave.contains("in.posedge"), "{wave}");
    }
    let swapped = SYNC_NET
        .replace(".CLK(clk_a)", ".CLK(clk_x)")
        .replace(".CLK(clk_b)", ".CLK(clk_a)")
        .replace(".CLK(clk_x)", ".CLK(clk_b)");
    different(&SYNC, &swapped);
    let falls = SYNC_NET
        .replace(
            "wire a, b;",
            "wire a, b, n;\n  sky130_fd_sc_hd__conb_1 t0 (.HI(n), .LO());",
        )
        .replace(
            "dfxtp_1 s2_q_reg (.CLK(clk_b), ",
            "dfrtn_1 s2_q_reg (.CLK_N(clk_b), .RESET_B(n), ",
        );
    let (edges, wave) = different(&SYNC, &falls);
    assert!(edges.contains("negedge clk_b"), "{edges}");
    // Each step has one edge of the port at most, and the waveform has its level.
    for l in edges.lines() {
        assert!(!(l.contains("posedge clk_b") && l.contains("negedge clk_b")));
    }
    assert!(wave.contains("clock.clk_b "), "{wave}");
}

const HALF_NET: &str = "module net_clk_half (clk_i, rst_ni, d_i, q_o);
  input clk_i, rst_ni, d_i;
  output q_o;
  wire a, b, x;
  sky130_fd_sc_hd__dfrtp_1 first_q_reg (.CLK(clk_i), .D(d_i), .RESET_B(rst_ni), .Q(a));
  sky130_fd_sc_hd__dfrtn_1 half_q_reg (.CLK_N(clk_i), .D(a), .RESET_B(rst_ni), .Q(b));
  sky130_fd_sc_hd__xor2_1 g0 (.A(a), .B(b), .X(x));
  sky130_fd_sc_hd__dfrtp_1 last_q_reg (.CLK(clk_i), .D(x), .RESET_B(rst_ni), .Q(q_o));
endmodule
";

#[test]
fn a_register_on_the_falling_edge_between_two_on_the_rising_one() {
    let (clocks, ..) = equivalent(&HALF, HALF_NET);
    assert_eq!(
        clocks,
        "a step is any set of these clock edges, in every order: posedge clk_i, negedge clk_i"
    );
    let rises = HALF_NET.replace(
        "dfrtn_1 half_q_reg (.CLK_N(clk_i)",
        "dfrtp_1 half_q_reg (.CLK(clk_i)",
    );
    let (edges, _) = different(&HALF, &rises);
    let both = |l: &str| l.contains("posedge") && l.contains("negedge");
    assert!(!edges.lines().any(both), "{edges}");
    let late = HALF_NET.replace(
        "dfrtp_1 last_q_reg (.CLK(clk_i)",
        "dfrtn_1 last_q_reg (.CLK_N(clk_i)",
    );
    different(&HALF, &late);
}

const DOMAINS_NET: &str =
    "module net_clk_domains (clk_a, rst_an, go_i, clk_b, rst_bn, pulse_o, busy_o);
  input clk_a, rst_an, go_i, clk_b, rst_bn;
  output pulse_o, busy_o;
  wire t, tn, a, b, c;
  sky130_fd_sc_hd__xor2_1 g0 (.A(t), .B(go_i), .X(tn));
  sky130_fd_sc_hd__dfrtp_1 tog_q_reg (.CLK(clk_a), .D(tn), .RESET_B(rst_an), .Q(t));
  sky130_fd_sc_hd__dfrtp_1 busy_q_reg (.CLK(clk_a), .D(go_i), .RESET_B(rst_an), .Q(busy_o));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[0] (.CLK(clk_b), .D(t), .RESET_B(rst_bn), .Q(a));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[1] (.CLK(clk_b), .D(a), .RESET_B(rst_bn), .Q(b));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[2] (.CLK(clk_b), .D(b), .RESET_B(rst_bn), .Q(c));
  sky130_fd_sc_hd__xor2_1 g1 (.A(b), .B(c), .X(pulse_o));
endmodule
";

#[test]
fn two_domains_with_resets_of_their_own() {
    equivalent(&DOMAINS, DOMAINS_NET);
    // A flop of one domain with the reset of the other one.
    let other = DOMAINS_NET.replace(".D(b), .RESET_B(rst_bn)", ".D(b), .RESET_B(rst_an)");
    different(&DOMAINS, &other);
    // A synchronous reset: a pulse of the reset between two edges shows it, also where the next value
    // at an edge is the same function.
    let sync = DOMAINS_NET.replace(
        "sky130_fd_sc_hd__dfrtp_1 busy_q_reg (.CLK(clk_a), .D(go_i), .RESET_B(rst_an), .Q(busy_o));",
        "wire g, q;
  sky130_fd_sc_hd__and2_1 g2 (.A(go_i), .B(rst_an), .X(g));
  sky130_fd_sc_hd__dfxtp_1 busy_q_reg (.CLK(clk_a), .D(g), .Q(q));
  sky130_fd_sc_hd__and2_1 g3 (.A(q), .B(rst_an), .X(busy_o));",
    );
    let (edges, _) = different(&DOMAINS, &sync);
    let quiet = |l: &str| !l.contains("posedge clk_a");
    assert!(edges.lines().any(quiet), "{edges}");
}

/// One side of the FIFO: `s` is the side, `o` the other one.
fn fifo_side(t: &mut String, s: &str, o: &str, go: &str, ready: &str) {
    let (clk, rst) = (format!("{s}_clk"), format!("{s}_rst_n"));
    for (n, a, b) in [(0, "g", 0), (1, "g", 1)] {
        let _ = writeln!(
            t,
            "  sky130_fd_sc_hd__xor2_1 {s}x{n} (.A({s}{a}{b}), .B({s}s2_{b}), .X({s}d{n}));"
        );
    }
    // Full when both bits differ from the pointer of the other side, empty when none does.
    let cell = if s == "w" { "nand2_1" } else { "or2_1" };
    let out = if s == "w" { "Y" } else { "X" };
    let _ = writeln!(
        t,
        "  sky130_fd_sc_hd__{cell} {s}r (.A({s}d0), .B({s}d1), .{out}({ready}));
  sky130_fd_sc_hd__and2_1 {s}e (.A({go}), .B({ready}), .X({s}en));
  sky130_fd_sc_hd__xor2_1 {s}n0 (.A({s}b0), .B({s}en), .X({s}b0n));
  sky130_fd_sc_hd__and2_1 {s}c0 (.A({s}b0), .B({s}en), .X({s}c));
  sky130_fd_sc_hd__xor2_1 {s}n1 (.A({s}b1), .B({s}c), .X({s}b1n));
  sky130_fd_sc_hd__xor2_1 {s}gn (.A({s}b0n), .B({s}b1n), .X({s}g0n));"
    );
    let sync = if s == "w" { "rs" } else { "ws" };
    for (name, d, q) in [
        (
            format!("{s}bin_q_reg[0]"),
            format!("{s}b0n"),
            format!("{s}b0"),
        ),
        (
            format!("{s}bin_q_reg[1]"),
            format!("{s}b1n"),
            format!("{s}b1"),
        ),
        (
            format!("{s}gray_q_reg[0]"),
            format!("{s}g0n"),
            format!("{s}g0"),
        ),
        (
            format!("{s}gray_q_reg[1]"),
            format!("{s}b1n"),
            format!("{s}g1"),
        ),
        (
            format!("{sync}1_q_reg[0]"),
            format!("{o}g0"),
            format!("{s}s1_0"),
        ),
        (
            format!("{sync}1_q_reg[1]"),
            format!("{o}g1"),
            format!("{s}s1_1"),
        ),
        (
            format!("{sync}2_q_reg[0]"),
            format!("{s}s1_0"),
            format!("{s}s2_0"),
        ),
        (
            format!("{sync}2_q_reg[1]"),
            format!("{s}s1_1"),
            format!("{s}s2_1"),
        ),
    ] {
        let _ = writeln!(
            t,
            "  sky130_fd_sc_hd__dfrtp_1 \\{name} (.CLK({clk}), .D({d}), .RESET_B({rst}), .Q({q}));"
        );
    }
}

/// The netlist of [`FIFO`].
fn fifo() -> String {
    let mut t =
        "module net_clk_fifo (w_clk, w_rst_n, w_valid_i, w_ready_o, w_data_i, r_clk, r_rst_n, \
                 r_ready_i, r_valid_o, r_data_o);
  input w_clk, w_rst_n, w_valid_i, r_clk, r_rst_n, r_ready_i;
  input [1:0] w_data_i;
  output w_ready_o, r_valid_o;
  output [1:0] r_data_o;
  wire wd0, wd1, wen, wb0, wb1, wb0n, wb1n, wc, wg0, wg1, wg0n, ws1_0, ws1_1, ws2_0, ws2_1;
  wire rd0, rd1, ren, rb0, rb1, rb0n, rb1n, rc, rg0, rg1, rg0n, rs1_0, rs1_1, rs2_0, rs2_1;
  wire wb0i, row0, q00, q01, q10, q11, d00, d01, d10, d11;
"
        .to_owned();
    // The two sides are alike: the enable, the binary pointer and its next value, the gray one, and the
    // two flops for the gray pointer of the other side.
    for (s, o, go, ready) in [
        ("w", "r", "w_valid_i", "w_ready_o"),
        ("r", "w", "r_ready_i", "r_valid_o"),
    ] {
        fifo_side(&mut t, s, o, go, ready);
    }
    t.push_str(
        "  sky130_fd_sc_hd__inv_1 i0 (.A(wb0), .Y(wb0i));
  sky130_fd_sc_hd__and2_1 we0 (.A(wen), .B(wb0i), .X(row0));\n",
    );
    for b in 0..2 {
        for (row, en) in [(0, "row0"), (1, "wc")] {
            let _ = writeln!(
                t,
                "  sky130_fd_sc_hd__mux2_1 m{row}{b} (.A0(q{row}{b}), .A1(w_data_i[{b}]), .S({en}), \
                 .X(d{row}{b}));
  sky130_fd_sc_hd__dfxtp_1 \\mem_q_reg[{row}][{b}] (.CLK(w_clk), .D(d{row}{b}), .Q(q{row}{b}));"
            );
        }
        let _ = writeln!(
            t,
            "  sky130_fd_sc_hd__mux2_1 o{b} (.A0(q0{b}), .A1(q1{b}), .S(rb0), .X(r_data_o[{b}]));"
        );
    }
    t.push_str("endmodule\n");
    t
}

#[test]
fn an_asynchronous_fifo_is_proved() {
    let (clocks, _, verdict) = equivalent(&FIFO, &fifo());
    assert!(clocks.ends_with("posedge w_clk, posedge r_clk"), "{clocks}");
    assert!(verdict.contains("posedge r_clk"), "{verdict}");
}

/// A flop of the pointer that crosses is on the clock that it comes from, or a row of the memory is on
/// the clock of the reader.
#[test]
fn a_fifo_with_a_flop_on_the_wrong_clock_is_different() {
    let net = fifo();
    for name in [
        "ws1_q_reg[0]",
        "rs2_q_reg[1]",
        "wgray_q_reg[0]",
        "mem_q_reg[1][0]",
    ] {
        let line = net.lines().find(|l| l.contains(name)).unwrap();
        let other = if line.contains(".CLK(w_clk)") {
            line.replace(".CLK(w_clk)", ".CLK(r_clk)")
        } else {
            line.replace(".CLK(r_clk)", ".CLK(w_clk)")
        };
        assert_ne!(line, other);
        different(&FIFO, &net.replace(line, &other));
    }
}

/// With one edge in use the list is the same run as that clock alone: the same files, byte by byte.
#[test]
fn a_list_with_one_clock_in_use_has_the_certificate_of_that_clock() {
    let gate = "module net_gate (clk_i, rst_ni, en_i, d_i, q_o);
  input clk_i, rst_ni, en_i, d_i;
  output q_o;
  wire gclk;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gclk));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(gclk), .D(d_i), .RESET_B(rst_ni), .Q(q_o));
endmodule
";
    let gold = Gold {
        name: "net_gate",
        clocks: &["clk_i"],
        resets: &["rst_ni"],
    };
    let run = |one: bool| {
        let d = tempfile::tempdir().unwrap();
        let mut j = job(d.path(), &gold, gate);
        if one {
            j.clock = ClockSpec::One {
                port: "clk_i".to_owned(),
                edge: Edge::Pos,
            };
        }
        let r = run_netlist(&j, &checker(), &FakeMeter::open());
        assert_eq!(r.verdict.status(), RunStatus::Equivalent);
        let clocks = r.diagnostics.iter().any(|d| d.code().as_str() == "EQV0041");
        assert!(!clocks, "{:?}", r.diagnostics);
        [
            "cert/step.aig",
            "cert/step.claims",
            "cert/cones.cert",
            "verdict.json",
            "points.tsv",
        ]
        .map(|f| std::fs::read(d.path().join("equiv").join(f)).unwrap())
    };
    assert_eq!(run(true), run(false));
}

/// A clock that the run does not name is a refusal with its name.
#[test]
fn the_list_of_the_clocks_is_complete() {
    let d = tempfile::tempdir().unwrap();
    let mut j = job(d.path(), &SYNC, SYNC_NET);
    let ClockSpec::Several(ports) = &mut j.clock else {
        panic!("a list of clocks");
    };
    ports.truncate(1);
    let r = run_netlist(&j, &no_runner(), &FakeMeter::open());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    let text = message(&r, "EQV0317");
    assert!(text.contains("the input port `clk_b`"), "{text}");
    assert!(
        text.contains("1 more registers and clock gates are on this net"),
        "{text}"
    );
}

const VECTOR: Gold = Gold {
    name: "net_clk_vector",
    clocks: &["clk_i", "clk_b"],
    resets: &[],
};
const OUT: Gold = Gold {
    name: "net_clk_out",
    clocks: &["clk_i"],
    resets: &["rst_ni"],
};

/// The clocks through buffers and inverters of the library. Bit 3 has the falling edge from an inverter in front of the
/// gate, bit 2 from a flop that waits for it.
const VECTOR_NET: &str = "module net_clk_vector (clk_i, clk_b, en_i, d_i, q_o);
  input clk_i, clk_b;
  input [2:0] en_i;
  input [4:0] d_i;
  output [4:0] q_o;
  wire n0, n1, a0, a1, c0, c1, m0, c3, b0;
  sky130_fd_sc_hd__clkinv_1 i0 (.A(clk_i), .Y(n0));
  sky130_fd_sc_hd__clkinv_1 i1 (.A(n0), .Y(n1));
  sky130_fd_sc_hd__dlclkp_1 icg0 (.CLK(n1), .GATE(en_i[0]), .GCLK(a0));
  sky130_fd_sc_hd__dlclkp_1 icg1 (.CLK(clk_i), .GATE(en_i[1]), .GCLK(a1));
  sky130_fd_sc_hd__dlclkp_1 icg3 (.CLK(n0), .GATE(en_i[2]), .GCLK(c3));
  sky130_fd_sc_hd__clkbuf_1 b1 (.A(a0), .X(c0));
  sky130_fd_sc_hd__clkinv_1 i2 (.A(a1), .Y(m0));
  sky130_fd_sc_hd__clkinv_1 i3 (.A(m0), .Y(c1));
  sky130_fd_sc_hd__clkbuf_1 b2 (.A(clk_b), .X(b0));
  sky130_fd_sc_hd__dfxtp_1 \\gen_reg[0].bit_q_reg (.CLK(c0), .D(d_i[0]), .Q(q_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\gen_reg[1].bit_q_reg (.CLK(c1), .D(d_i[1]), .Q(q_o[1]));
  sky130_fd_sc_hd__dfxtp_1 \\gen_reg[2].bit_q_reg (.CLK(n0), .D(d_i[2]), .Q(q_o[2]));
  sky130_fd_sc_hd__dfxtp_1 \\gen_reg[3].bit_q_reg (.CLK(c3), .D(d_i[3]), .Q(q_o[3]));
  sky130_fd_sc_hd__dfxtp_1 \\gen_reg[4].bit_q_reg (.CLK(b0), .D(d_i[4]), .Q(q_o[4]));
endmodule
";

#[test]
fn a_vector_of_clocks_is_proved_bit_by_bit() {
    let (clocks, ..) = equivalent(&VECTOR, VECTOR_NET);
    assert_eq!(
        clocks,
        "a step is any set of these clock edges, in every order: posedge clk_i, negedge clk_i, \
         posedge clk_b"
    );
}

/// Two bits of the vector swapped, one inverter less or more, the enable of another gate, and the other clock.
#[test]
fn a_wrong_clock_of_a_vector_is_different() {
    for (from, to) in [
        ("[0].bit_q_reg (.CLK(c0)", "[0].bit_q_reg (.CLK(c1)"),
        ("[2].bit_q_reg (.CLK(n0)", "[2].bit_q_reg (.CLK(n1)"),
        ("[3].bit_q_reg (.CLK(c3)", "[3].bit_q_reg (.CLK(n0)"),
        ("[4].bit_q_reg (.CLK(b0)", "[4].bit_q_reg (.CLK(n0)"),
        ("icg3 (.CLK(n0)", "icg3 (.CLK(n1)"),
        (
            "icg0 (.CLK(n1), .GATE(en_i[0])",
            "icg0 (.CLK(n1), .GATE(en_i[2])",
        ),
    ] {
        let wrong = VECTOR_NET.replace(from, to);
        assert_ne!(wrong, VECTOR_NET, "{from}");
        different(&VECTOR, &wrong);
    }
    // The inverse of a gated clock rises when the gated clock falls, and a gate on it opens there.
    for (from, to) in [
        ("[1].bit_q_reg (.CLK(c1)", "[1].bit_q_reg (.CLK(m0)"),
        ("icg0 (.CLK(n1)", "icg0 (.CLK(m0)"),
    ] {
        let late = VECTOR_NET.replace(from, to);
        assert_ne!(late, VECTOR_NET);
        different(&VECTOR, &late);
    }
}

/// Runs a netlist that is refused and gives the first error.
fn refused(gold: &Gold, text: &str) -> (String, String) {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&job(d.path(), gold, text), &no_runner(), &FakeMeter::open());
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Refused, "{:?}", r.diagnostics);
    let mut errors = { r.diagnostics.iter() }.filter(|d| d.severity() == Severity::Error);
    let d = errors.next().unwrap();
    (d.code().as_str().to_owned(), d.message.clone())
}

const OUT_NET: &str = "module net_clk_out (clk_i, rst_ni, en_i, d_i, clk_o, q_o);
  input clk_i, rst_ni, en_i, d_i;
  output [3:0] clk_o;
  output q_o;
  wire en, on, g;
  sky130_fd_sc_hd__dfrtp_1 en_q_reg (.CLK(clk_i), .D(en_i), .RESET_B(rst_ni), .Q(en));
  sky130_fd_sc_hd__buf_1 b0 (.A(en), .X(on));
  sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk_i), .GATE(on), .GCLK(g));
  sky130_fd_sc_hd__clkbuf_1 b1 (.A(clk_i), .X(clk_o[0]));
  sky130_fd_sc_hd__clkinv_1 i0 (.A(clk_i), .Y(clk_o[1]));
  sky130_fd_sc_hd__clkbuf_1 b2 (.A(g), .X(clk_o[2]));
  sky130_fd_sc_hd__buf_1 b3 (.A(d_i), .X(clk_o[3]));
  sky130_fd_sc_hd__dfxtp_1 r_q_reg (.CLK(g), .D(d_i), .Q(q_o));
endmodule
";

/// A clock at an output port: the clock is compared by its wave and the enable of its gate by a claim.
#[test]
fn a_clock_at_an_output_port_has_the_clock_and_the_enable_of_gold() {
    let (_, r) = proved(&OUT, OUT_NET);
    let bits: Vec<&str> = r.verdict.bits().iter().map(|b| b.bit.as_str()).collect();
    assert_eq!(
        bits,
        ["clk_o[0]", "clk_o[1]", "clk_o[2]", "clk_o[3]", "q_o"]
    );
    // The enable before the register, and no gate.
    for (from, to) in [(".GATE(on)", ".GATE(en_i)"), ("b2 (.A(g)", "b2 (.A(clk_i)")] {
        let (edges, _) = different(&OUT, &OUT_NET.replace(from, to));
        // The last step has the edge that reads the enable.
        assert!(edges.trim_end().ends_with("posedge clk_i"), "{edges}");
    }
    let swap = OUT_NET
        .replace("(clk_o[0])", "(clk_x)")
        .replace("(clk_o[1])", "(clk_o[0])");
    for (text, what) in [
        (swap.replace("(clk_x)", "(clk_o[1])"), "bit 0"),
        (OUT_NET.replace("b1 (.A(clk_i)", "b1 (.A(d_i)"), "bit 0"),
        (OUT_NET.replace("b3 (.A(d_i)", "b3 (.A(clk_i)"), "bit 3"),
    ] {
        let (code, why) = refused(&OUT, &text);
        assert_eq!(code, "EQV0367", "{why}");
        assert!(why.starts_with(what), "{why}");
    }
}

const PULSE: Gold = Gold {
    name: "net_rst_pulse",
    clocks: &["clk_i"],
    resets: &["rst_ni"],
};
const FALL: Gold = Gold {
    name: "net_clk_fall",
    clocks: &["clk_i"],
    resets: &["rst_ni"],
};

/// The job of a run with one clock and its edge.
fn one_clock(d: &Path, gold: &Gold, edge: Edge, text: &str) -> NetlistJob {
    let mut j = job(d, gold, text);
    j.clock = ClockSpec::One {
        port: gold.clocks[0].to_owned(),
        edge,
    };
    j
}

const PULSE_NET: &str = "module net_rst_pulse (clk_i, rst_ni, d_i, q_o);
  input clk_i, rst_ni, d_i;
  output q_o;
  wire r, g;
  sky130_fd_sc_hd__and2_1 g0 (.A(d_i), .B(rst_ni), .X(g));
  sky130_fd_sc_hd__dfxtp_1 r_q_reg (.CLK(clk_i), .D(g), .Q(r));
  sky130_fd_sc_hd__and2_1 g1 (.A(r), .B(rst_ni), .X(q_o));
endmodule
";

const FALL_NET: &str = "module net_clk_fall (clk_i, rst_ni, en_i, d_i, q_o);
  input clk_i, rst_ni, en_i, d_i;
  output q_o;
  wire g;
  sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk_i), .GATE(en_i), .GCLK(g));
  sky130_fd_sc_hd__dfrtn_1 r_q_reg (.CLK_N(g), .D(d_i), .RESET_B(rst_ni), .Q(q_o));
endmodule
";

/// A pulse of the reset between two edges clears the register of gold and not the flop. The next value at an
/// edge is the same function, and the reset masks the output while it is active, so only a step without
/// an edge tells them apart.
#[test]
fn a_reset_that_waits_for_the_edge_is_no_asynchronous_one() {
    let right = PULSE_NET
        .replace(
            "dfxtp_1 r_q_reg (.CLK(clk_i), ",
            "dfrtp_1 r_q_reg (.RESET_B(rst_ni), .CLK(clk_i), ",
        )
        .replace(".D(g)", ".D(d_i)");
    let run = |text: &str, runner: &FakeRunner| {
        let d = tempfile::tempdir().unwrap();
        let j = one_clock(d.path(), &PULSE, Edge::Pos, text);
        let r = run_netlist(&j, runner, &FakeMeter::open());
        (d, r)
    };
    let (d, r) = run(&right, &checker());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert!(accepted(d.path()));
    let (d, r) = run(PULSE_NET, &no_runner());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let edges = std::fs::read_to_string(d.path().join("equiv/cex/b0.clocks")).unwrap();
    let is_quiet = |l: &str| l.ends_with(": none");
    assert!(edges.lines().any(is_quiet), "{edges}");
    assert!(
        edges.lines().any(|l| l.ends_with(": posedge clk_i")),
        "{edges}"
    );
}

const GATED: Gold = Gold {
    name: "net_clk_gated",
    clocks: &["clk_i"],
    resets: &[],
};

const GATED_NET: &str = "module net_clk_gated (clk_i, en_i, go_i, d_i, a_o, b_o, c_o);
  input clk_i, en_i, go_i, d_i;
  output a_o, b_o, c_o;
  wire g, n, k;
  sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk_i), .GATE(en_i), .GCLK(g));
  sky130_fd_sc_hd__inv_1 u0 (.A(g), .Y(n));
  sky130_fd_sc_hd__dlclkp_1 icg2 (.CLK(n), .GATE(go_i), .GCLK(k));
  sky130_fd_sc_hd__dfxtp_1 a_o_reg (.CLK(g), .D(d_i), .Q(a_o));
  sky130_fd_sc_hd__dfrtn_1 b_o_reg (.CLK_N(g), .D(a_o), .RESET_B(1'b1), .Q(b_o));
  sky130_fd_sc_hd__dfxtp_1 c_o_reg (.CLK(k), .D(d_i), .Q(c_o));
endmodule
";

/// The gated clock falls when the enable was 1 at the rising edge, and a gate on its inverse opens there. The
/// latches of both gates are latches in the RTL and cells in the netlist. No name says that they are one.
#[test]
fn both_edges_of_a_gated_clock_are_proved() {
    let (clocks, ..) = equivalent(&GATED, GATED_NET);
    assert_eq!(
        clocks,
        "a step is any set of these clock edges, in every order: posedge clk_i, negedge clk_i"
    );
}

/// The enable of now in place of the one of the rising edge, in a gate for the falling edge or in front of the
/// data, and a gate that opens at the wrong edge.
#[test]
fn a_falling_edge_with_the_enable_of_now_is_different() {
    let b = GATED_NET.lines().find(|l| l.contains("b_o_reg")).unwrap();
    let own = "  wire m, h;
  sky130_fd_sc_hd__inv_1 u1 (.A(clk_i), .Y(m));
  sky130_fd_sc_hd__dlclkp_1 icg3 (.CLK(m), .GATE(en_i), .GCLK(h));
  sky130_fd_sc_hd__dfxtp_1 b_o_reg (.CLK(h), .D(a_o), .Q(b_o));";
    let mux = "  wire m;
  sky130_fd_sc_hd__mux2_1 u1 (.A0(b_o), .A1(a_o), .S(en_i), .X(m));
  sky130_fd_sc_hd__dfrtn_1 b_o_reg (.CLK_N(clk_i), .D(m), .RESET_B(1'b1), .Q(b_o));";
    for wrong in [
        GATED_NET.replace(b, own),
        GATED_NET.replace(b, mux),
        GATED_NET.replace("icg2 (.CLK(n)", "icg2 (.CLK(g)"),
        GATED_NET.replace("icg2 (.CLK(n), .GATE(go_i)", "icg2 (.CLK(n), .GATE(en_i)"),
    ] {
        assert_ne!(wrong, GATED_NET);
        different(&GATED, &wrong);
    }
}

/// A register on the falling edge of the gated clock is none that has the enable at the falling edge.
#[test]
fn an_enable_at_the_falling_edge_is_not_the_one_of_a_gate() {
    different(&FALL, FALL_NET);
    let right = "module net_clk_fall (clk_i, rst_ni, en_i, d_i, q_o);
  input clk_i, rst_ni, en_i, d_i;
  output q_o;
  wire n;
  sky130_fd_sc_hd__mux2_1 g0 (.A0(q_o), .A1(d_i), .S(en_i), .X(n));
  sky130_fd_sc_hd__dfrtn_1 r_q_reg (.CLK_N(clk_i), .D(n), .RESET_B(rst_ni), .Q(q_o));
endmodule
";
    let d = tempfile::tempdir().unwrap();
    let j = one_clock(d.path(), &FALL, Edge::Neg, right);
    let r = run_netlist(&j, &checker(), &FakeMeter::open());
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
    assert!(accepted(d.path()));
}

const DATA: Gold = Gold {
    name: "net_clk_data",
    clocks: &["clk_i", "clk_b"],
    resets: &["rst_ni"],
};

const DATA_NET: &str =
    "module net_clk_data (clk_i, clk_b, rst_ni, en_i, d_i, pulse_o, same_o, other_o);
  input clk_i, clk_b, rst_ni, en_i, d_i;
  output pulse_o, same_o, other_o;
  wire s, o;
  sky130_fd_sc_hd__and2_1 u0 (.A(en_i), .B(clk_i), .X(pulse_o));
  sky130_fd_sc_hd__xor2_1 u1 (.A(clk_i), .B(d_i), .X(s));
  sky130_fd_sc_hd__dfrtp_1 same_o_reg (.CLK(clk_i), .D(s), .RESET_B(rst_ni), .Q(same_o));
  sky130_fd_sc_hd__nor2b_1 u2 (.A(clk_i), .B_N(d_i), .Y(o));
  sky130_fd_sc_hd__dfrtp_1 other_o_reg (.CLK(clk_b), .D(o), .RESET_B(rst_ni), .Q(other_o));
endmodule
";

/// An output that is a function of the clock, a register that reads its own clock and one that reads another one.
#[test]
fn a_clock_that_is_read_as_data_is_proved() {
    let (clocks, ..) = equivalent(&DATA, DATA_NET);
    assert_eq!(
        clocks,
        "a step is any set of these clock edges, in every order: posedge clk_i, posedge clk_b"
    );
}

/// A reader of the clock that takes its inverse, or none. A register on the clock itself reads the level from before or
/// after its edge, so there a wrong one is seen only when it is wrong for both.
#[test]
fn a_wrong_reader_of_a_clock_is_different_when_both_levels_show_it() {
    for (from, to) in [
        (
            "and2_1 u0 (.A(en_i), .B(clk_i)",
            "nor2b_1 u0 (.A(clk_i), .B_N(en_i)",
        ),
        (
            "nor2b_1 u2 (.A(clk_i), .B_N(d_i), .Y(o))",
            "and2_1 u2 (.A(clk_i), .B(d_i), .X(o))",
        ),
    ] {
        let wrong = DATA_NET
            .replace(from, to)
            .replace("(en_i), .X(pulse_o)", "(en_i), .Y(pulse_o)");
        let wrong = wrong.replace(".B_N(en_i), .X(", ".B_N(en_i), .Y(");
        assert_ne!(wrong, DATA_NET);
        let (edges, _) = different(&DATA, &wrong);
        // The level is no edge, and it does not change in the step that shows the difference.
        let last = edges.lines().last().unwrap();
        assert!(!last.contains("clk_i"), "{edges}");
    }
    // An inverter: the netlist reads 1 before the edge where gold can read 1 after it.
    let wrong = DATA_NET.replace(
        "xor2_1 u1 (.A(clk_i), .B(d_i), .X(s))",
        "xnor2_1 u1 (.A(clk_i), .B(d_i), .Y(s))",
    );
    assert_ne!(wrong, DATA_NET);
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &job(d.path(), &DATA, &wrong),
        &checker(),
        &FakeMeter::open(),
    );
    let of = |port: &str| {
        let mut bits = r.verdict.bits().iter();
        bits.find(|b| b.bit.contains(port)).unwrap().status
    };
    assert_eq!(of("same_o"), BitStatus::Undecided, "{:?}", r.diagnostics);
    assert_eq!(of("pulse_o"), BitStatus::Proved);
    assert_eq!(of("other_o"), BitStatus::Proved);
}

const GDATA: Gold = Gold {
    name: "net_clk_gdata",
    clocks: &["clk_i", "clk_b"],
    resets: &[],
};

const GDATA_NET: &str = "module net_clk_gdata (clk_i, clk_b, en_i, d_i, q_o, r_o, p_o);
  input clk_i, clk_b, en_i, d_i;
  output q_o, r_o, p_o;
  wire g, x;
  sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk_i), .GATE(en_i), .GCLK(g));
  sky130_fd_sc_hd__dfxtp_1 q_o_reg (.CLK(clk_i), .D(g), .Q(q_o));
  sky130_fd_sc_hd__xor2_1 u0 (.A(g), .B(d_i), .X(x));
  sky130_fd_sc_hd__dfxtp_1 r_o_reg (.CLK(clk_b), .D(x), .Q(r_o));
  sky130_fd_sc_hd__or2_1 u1 (.A(g), .B(d_i), .X(p_o));
endmodule
";

/// The bits of a run by the port, with their status.
fn status_of(gold: &Gold, text: &str) -> Vec<(String, BitStatus)> {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&job(d.path(), gold, text), &checker(), &FakeMeter::open());
    let bits = r.verdict.bits().iter();
    bits.map(|b| (b.bit.clone(), b.status)).collect()
}

/// A gated clock that a register on its own clock, a register on another one and an output read. The gate is a cell of
/// the library in the netlist.
#[test]
fn a_gated_clock_that_is_read_as_data_is_proved() {
    proved(&GDATA, GDATA_NET);
}

/// A flop that has the enable, with the clock, is the gated clock between two edges. At the rising edge the latch of the
/// gate shows the enable of now and the flop the one before. So a register at this edge that gets the clock from after
/// it differs, and the bits are not proved. No run is called different: gold can read the clock from before the edge,
/// and what the other readers get is right.
#[test]
fn a_gated_clock_made_from_a_flop_is_not_proved() {
    let icg = GDATA_NET.lines().find(|l| l.contains("dlclkp_1")).unwrap();
    let flop = GDATA_NET.replace(
        icg,
        "  wire e;
  sky130_fd_sc_hd__dfxtp_1 e_q_reg (.CLK(clk_i), .D(en_i), .Q(e));
  sky130_fd_sc_hd__and2_1 a0 (.A(clk_i), .B(e), .X(g));",
    );
    for (bit, status) in status_of(&GDATA, &flop) {
        assert_eq!(status, BitStatus::Undecided, "{bit}");
    }
}

/// The enable without a latch: between two edges the clock follows it. A register on another clock and an output see
/// that. The register on the clock itself can read it from before the edge in both designs.
#[test]
fn a_gated_clock_without_its_latch_is_different() {
    let icg = GDATA_NET.lines().find(|l| l.contains("dlclkp_1")).unwrap();
    let bare = "  sky130_fd_sc_hd__and2_1 a0 (.A(clk_i), .B(en_i), .X(g));";
    let wrong = GDATA_NET.replace(icg, bare);
    different(&GDATA, &wrong);
    let of = status_of(&GDATA, &wrong);
    let status = |port: &str| of.iter().find(|b| b.0 == port).unwrap().1;
    assert_eq!(status("p_o"), BitStatus::Different);
    assert_ne!(status("r_o"), BitStatus::Proved);
}

const TEST: Gold = Gold {
    name: "net_clk_test",
    clocks: &["clk_i", "tck_i"],
    resets: &[],
};

const TEST_NET: &str = "module net_clk_test (clk_i, tck_i, test_i, d_i, q_o);
  input clk_i, tck_i, test_i, d_i;
  output q_o;
  wire ck, a;
  sky130_fd_sc_hd__mux2_1 m (.A0(clk_i), .A1(tck_i), .S(test_i), .X(ck));
  sky130_fd_sc_hd__dfxtp_1 a_q_reg (.CLK(ck), .D(d_i), .Q(a));
  sky130_fd_sc_hd__dfrtn_1 r_q_reg (.CLK_N(ck), .D(a), .RESET_B(1'b1), .Q(q_o));
endmodule
";

/// A test multiplexer is a wire when the run holds its selector, in the RTL and as a cell of the netlist. The clock
/// that it does not take clocks nothing.
#[test]
fn a_multiplexer_of_clocks_with_a_held_selector_is_a_wire() {
    let run = |text: &str, test: bool, runner: &FakeRunner| {
        let d = tempfile::tempdir().unwrap();
        let mut j = job(d.path(), &TEST, text);
        j.constants = vec![("test_i".to_owned(), test)];
        let r = run_netlist(&j, runner, &FakeMeter::open());
        (d, r)
    };
    let direct = |clk: &str| {
        let line = TEST_NET.lines().find(|l| l.contains("mux2_1")).unwrap();
        TEST_NET
            .replace(line, "")
            .replace("(ck)", &format!("({clk})"))
    };
    for (test, clk, other) in [(false, "clk_i", "tck_i"), (true, "tck_i", "clk_i")] {
        for text in [TEST_NET.to_owned(), direct(clk)] {
            let (d, r) = run(&text, test, &checker());
            let status = r.verdict.status();
            assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
            assert!(accepted(d.path()));
            assert_eq!(
                message(&r, "EQV0040"),
                format!(
                    "a step is any set of these clock edges, in every order: posedge {clk}, negedge \
                     {clk}; nothing is clocked by {other}"
                )
            );
            // The result says under which value of the port it holds.
            assert!(message(&r, "EQV0028").contains("test_i"));
        }
        let (_, r) = run(&direct(other), test, &no_runner());
        let status = r.verdict.status();
        assert_eq!(status, RunStatus::Different, "{:?}", r.diagnostics);
    }
}

const TAG: Gold = Gold {
    name: "net_clk_tag",
    clocks: &["clk_i", "tag_i[2]"],
    resets: &[],
};

const TAG_NET: &str = "module net_clk_tag (clk_i, tag_i, q_o);
  input clk_i;
  input [2:0] tag_i;
  output q_o;
  wire op, sent, d;
  sky130_fd_sc_hd__dfxtp_1 \\u_client/op_q_reg (.CLK(tag_i[2]), .D(tag_i[1]), .Q(op));
  sky130_fd_sc_hd__mux2_1 m0 (.A0(sent), .A1(tag_i[0]), .S(op), .X(d));
  sky130_fd_sc_hd__dfxtp_1 \\u_client/out_o_reg (.CLK(tag_i[2]), .D(d), .Q(sent));
  sky130_fd_sc_hd__dfxtp_1 q_o_reg (.CLK(clk_i), .D(sent), .Q(q_o));
endmodule
";

/// A clock that is a member of a struct port is named by its bit. The other members stay data, also between
/// the edges of the clock.
#[test]
fn a_clock_is_a_bit_of_a_port() {
    let (clocks, _, verdict) = equivalent(&TAG, TAG_NET);
    assert_eq!(
        clocks,
        "a step is any set of these clock edges, in every order: posedge clk_i, posedge tag_i[2]"
    );
    assert!(
        verdict.contains(r#""edge":"posedge tag_i[2]""#),
        "{verdict}"
    );
    // The members in each other's place, a flop on the other clock, and one on the other edge.
    for (from, to) in [
        (".D(tag_i[1])", ".D(tag_i[0])"),
        (".A1(tag_i[0])", ".A1(tag_i[1])"),
        ("out_o_reg (.CLK(tag_i[2])", "out_o_reg (.CLK(clk_i)"),
        ("op_q_reg (.CLK(tag_i[2])", "op_q_reg (.CLK(not_clk)"),
    ] {
        assert!(TAG_NET.contains(from));
        let inverter =
            "  wire not_clk;\n  sky130_fd_sc_hd__inv_1 u0 (.A(tag_i[2]), .Y(not_clk));\nendmodule";
        let wrong = TAG_NET.replace(from, to).replace("endmodule", inverter);
        let (edges, wave) = different(&TAG, &wrong);
        assert!(edges.contains("posedge tag_i[2]"), "{edges}");
        assert!(wave.contains("in.tag_i[0]"), "{wave}");
    }
}

/// The port as a whole is no clock, and the refusal names the bit that the run lacks.
#[test]
fn a_bit_of_a_port_that_clocks_a_register_has_to_be_named() {
    for (port, code, text) in [
        ("tag_i", "EQV0319", "the clock port `tag_i` has width 3"),
        ("tag_i[1]", "EQV0317", "the input port `tag_i[2]`"),
        ("tag_i[3]", "EQV0319", "no input port `tag_i[3]`"),
    ] {
        let d = tempfile::tempdir().unwrap();
        let mut j = job(d.path(), &TAG, TAG_NET);
        let ClockSpec::Several(ports) = &mut j.clock else {
            panic!("a list of clocks");
        };
        ports[1].port = port.to_owned();
        let r = run_netlist(&j, &no_runner(), &FakeMeter::open());
        assert_eq!(r.verdict.status(), RunStatus::Refused);
        let found = message(&r, code);
        assert!(found.contains(text), "{found}");
    }
}
