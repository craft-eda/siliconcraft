//! Pad wires: the `inout` ports of the modules, what joins them, and logic on one.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_api::diag::Severity;
use craft_astli::Failure;
use craft_word::{VerifyOptions, verify};

use crate::cells::{run, say};
use crate::elaborate::print;

/// The names, `inout` ports and entries of the attach list of each module of a design that the
/// verifier takes, and the notes.
fn wires(text: &str) -> (Vec<String>, Vec<String>) {
    let done = run(text, &[]).unwrap();
    let report = verify(
        &done.ir,
        &craft_db::DpRegionTable::default(),
        &VerifyOptions::structural(100),
    );
    let errors = report.diags.iter();
    let errors: Vec<_> = errors.filter(|d| d.severity() == Severity::Error).collect();
    assert!(errors.is_empty(), "{errors:?}");
    let ir = print(&done.ir);
    let lines = ir.lines().map(str::trim);
    let lines = lines
        .skip_while(|l| !l.starts_with("module"))
        .filter(|l| {
            ["module", "inout", "attach"]
                .iter()
                .any(|w| l.starts_with(w))
        })
        .map(str::to_owned);
    let notes = done.pads.iter().map(|d| say(text, d));
    (lines.collect(), notes.collect())
}

/// The errors of a design with something on a pad wire that is none.
fn refused(text: &str) -> Vec<String> {
    match run(text, &[]) {
        Err(Failure::Pads(all)) => all.iter().map(|d| say(text, d)).collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_pad_goes_down_to_the_pin_of_a_cell() {
    let text = "module ring (inout wire [2:0] io, output logic [2:0] y);
      PAD u [2:0] (.IO(io), .Y(y));
    endmodule
    module t (inout wire a, inout wire [2:0] b, inout wire [0:0] lone, output logic [3:0] y);
      ring u_ring (.io({b[0], a, b[2]}), .y(y[2:0]));
      PAD u_pad (.IO(b[1]), .Y(y[3]));
    endmodule";
    let (wires, notes) = wires(text);
    assert_eq!(notes, [""; 0]);
    assert_eq!(
        wires,
        [
            "module \"ring\" {",
            "inout \"io\" : i3",
            "attach \"io[0]\" port \"io\" 0..1, pin \"u[0]\" \"IO\" 0..1",
            "attach \"io[1]\" port \"io\" 1..2, pin \"u[1]\" \"IO\" 0..1",
            "attach \"io[2]\" port \"io\" 2..3, pin \"u[2]\" \"IO\" 0..1",
            "module \"t\" {",
            "inout \"a\" : i1",
            "inout \"b\" : i3",
            "inout \"lone\" vector : i1",
            "attach \"a\" port \"a\" 0..1, pin \"u_ring\" \"io\" 1..2",
            "attach \"b[0]\" port \"b\" 0..1, pin \"u_ring\" \"io\" 2..3",
            "attach \"b[1]\" port \"b\" 1..2, pin \"u_pad\" \"IO\" 0..1",
            "attach \"b[2]\" port \"b\" 2..3, pin \"u_ring\" \"io\" 0..1",
            "attach \"lone\" port \"lone\" 0..1",
        ]
    );
}

/// The direction that a wrapper declares its pad with is not the one of the wire, in the wrapper
/// and in each module above it.
#[test]
fn a_port_on_a_pad_is_an_inout_whatever_it_is_declared() {
    let text = "module wrap (input wire pad, output logic y);
      PAD u (.IO(pad), .Y(y));
    endmodule
    module t (output wire p, output logic y);
      wrap u (.pad(p), .y(y));
    endmodule";
    let (wires, notes) = wires(text);
    assert_eq!(
        wires,
        [
            "module \"wrap\" {",
            "inout \"pad\" : i1",
            "attach \"pad\" port \"pad\" 0..1, pin \"u\" \"IO\" 0..1",
            "module \"t\" {",
            "inout \"p\" : i1",
            "attach \"p\" port \"p\" 0..1, pin \"u\" \"pad\" 0..1",
        ]
    );
    let says = "is on a pad wire (an `inout` pin); it is lowered as an `inout` port";
    assert_eq!(
        notes,
        [
            format!("RTL0279 pad: port `pad` of module `wrap` is declared input and {says}"),
            format!("RTL0279 p: port `p` of module `t` is declared output and {says}"),
        ]
    );
}

/// An assignment with no logic on either side joins wires, in any order and through nets that no
/// port or pin names.
#[test]
fn an_assignment_of_nets_joins_wires() {
    let text = "module t (output wire [1:0] bus, inout wire p, output logic [2:0] y);
      wire a, b, q, r;
      assign bus = {b, a};
      PAD u0 (.IO(a), .Y(y[0]));
      PAD u1 (.IO(b), .Y(y[1]));
      assign r = q;
      assign q = p;
      PAD u2 (.IO(r), .Y(y[2]));
    endmodule";
    let (wires, notes) = wires(text);
    assert_eq!(notes.len(), 1);
    assert_eq!(
        wires,
        [
            "module \"t\" {",
            "inout \"bus\" : i2",
            "inout \"p\" : i1",
            "attach \"bus[0]\" port \"bus\" 0..1, pin \"u0\" \"IO\" 0..1",
            "attach \"bus[1]\" port \"bus\" 1..2, pin \"u1\" \"IO\" 0..1",
            "attach \"p\" port \"p\" 0..1, pin \"u2\" \"IO\" 0..1",
        ]
    );
}

/// The entry of a wire with two ports has the name of the first, whichever is assigned.
#[test]
fn a_wire_of_two_ports_has_the_name_of_the_first() {
    let text = "module t (inout wire p, output wire r, output logic y);
      PAD u (.IO(p), .Y(y));
      assign r = p;
    endmodule";
    let (wires, _) = wires(text);
    assert_eq!(
        wires,
        [
            "module \"t\" {",
            "inout \"p\" : i1",
            "inout \"r\" : i1",
            "attach \"p\" port \"p\" 0..1, port \"r\" 0..1, pin \"u\" \"IO\" 0..1",
        ]
    );
}

/// The output of a cell drives a wire and the input of one loads it.
#[test]
fn the_other_pins_of_a_cell_are_on_a_wire() {
    let text = "module t (inout wire [1:0] p, output logic y, z);
      PAD u (.IO(p[0]), .Y());
      leaf_1 load (.A(p[0]), .Y(y));
      ESD esd (.P(p), .A(p[1]), .Y(z));
      wire w;
      PAD v (.IO(w), .Y());
      leaf_1 drive (.A(y), .Y(w));
    endmodule";
    let (wires, notes) = wires(text);
    assert_eq!(notes, [""; 0]);
    assert_eq!(
        wires,
        [
            "module \"t\" {",
            "inout \"p\" : i2",
            "attach \"p[0]\" port \"p\" 0..1, pin \"u\" \"IO\" 0..1, pin \"esd\" \"P\" 0..1, load \"load\" \"A\" 0..1",
            "attach \"p[1]\" port \"p\" 1..2, pin \"esd\" \"P\" 1..2, load \"esd\" \"A\" 0..1",
            "attach \"w\" pin \"v\" \"IO\" 0..1, drive \"drive\" \"Y\" 0..1",
        ]
    );
}

/// Every module with an error is said, but not those above one.
#[test]
fn logic_on_a_pad_is_refused() {
    let text = "module wrap (input logic pad);
      PAD u (.IO(pad), .Y());
    endmodule
    module gives (output logic y);
      assign y = 1'b1;
    endmodule
    module takes (input logic a, output logic y);
      assign y = a;
    endmodule
    module nodes (inout wire p, inout wire q, input logic a, clk, output logic y, z);
      assign y = p & a;
      always_ff @(posedge clk) z <= q;
      assign p = !a;
    endmodule
    module pins (inout wire p, input logic a, b, output logic y);
      gives u (.y(p));
      takes v (.a(p), .y(y));
      wrap w (.pad(a & b));
      leaf_1 x (.A(~p), .Y());
    endmodule
    module t (inout wire [2:0] p, input logic a, b, output logic [2:0] y);
      nodes u (.p(p[0]), .q(p[1]), .a, .clk(b), .y(y[0]), .z(y[1]));
      pins v (.p(p[2]), .a, .b, .y(y[2]));
      assign p[0] = !a;
    endmodule";
    let tri = "tri-state logic on an inout is not supported";
    assert_eq!(
        refused(text),
        [
            format!("RTL0272 y = p & a: logic reads the inout `p`; {tri}"),
            format!("RTL0272 always_ff @(posedge clk) z <= q;: logic reads the inout `q`; {tri}"),
            format!("RTL0273 p = !a: logic drives the inout `p`; {tri}"),
            "RTL0273 gives u (.y(p)): output pin `y` of instance `u` is logic of a module with a body and drives the inout net `p`; a pad wire is driven by the output pin of a cell".to_owned(),
            format!("RTL0272 takes v (.a(p), .y(y)): logic reads the inout `p`; {tri}"),
            "RTL0274 wrap w (.pad(a & b)): inout pin `pad` (a pad port, declared input) of instance `w` is connected to something that is not a net, a constant select or a concatenation of them".to_owned(),
            format!("RTL0272 leaf_1 x (.A(~p), .Y()): logic reads the inout `p`; {tri}"),
        ]
    );
}

#[test]
fn what_is_on_a_pad_in_part_is_refused() {
    let text = "module t (output wire [1:0] p, input logic a, output logic y);
      wire [1:0] w, x;
      PAD u (.IO(p[0]), .Y(y));
      PAD v (.IO(w[0]), .Y());
      assign x = {w[0], a};
      MEM m (.CLK(a), .A(w), .Q());
      MEM n (.CLK(a), .A(), .Q(w));
    endmodule";
    assert_eq!(
        refused(text),
        [
            "RTL0280 p: the output port `p` is on a pad wire in only some of its bits; a port with a direction is a pad port whole",
            "RTL0282 x = {w[0], a}: the assignment to `x` from `w` joins bits of a pad wire to bits that are on no pad wire; a connection of pad wires is on pad wires only",
            "RTL0274 MEM m (.CLK(a), .A(w), .Q()): input pin `A` of instance `m` is connected to bits of a pad wire and to bits that are on no wire",
            "RTL0274 MEM n (.CLK(a), .A(), .Q(w)): output pin `Q` of instance `n` drives the inout net `w` in a way that is not one select of it with the width of the pin",
        ]
    );
}

#[test]
fn an_assignment_between_two_pads_is_refused() {
    let text = "module t (inout wire a, inout wire b);
      PAD u (.IO(a), .Y());
      PAD v (.IO(b), .Y());
      assign a = b;
    endmodule";
    assert_eq!(
        refused(text),
        [
            "RTL0283 a = b: the assignment to `a` from `b` joins two wires that each have an `inout` pin of an instance; a connection of pad wires may not short two pads"
        ]
    );
}

#[test]
fn the_target_of_an_assignment_of_pads_has_one_driver() {
    let text = "module t (inout wire p, input logic a, output wire q);
      wire w;
      assign w = p;
      PAD u (.IO(w), .Y());
      leaf_1 d (.A(a), .Y(w));
      assign q = p;
      assign q = w;
    endmodule";
    let twice = |bit: &str, at: &str, from: &str| {
        format!(
            "RTL0202 {at}: bit 0 of `{bit}` has more than one driver: the assignment to `{bit}` from `{from}` joins pad wires, and another source drives it"
        )
    };
    assert_eq!(
        refused(text),
        [
            twice("w", "w = p", "p"),
            twice("q", "q = p", "p"),
            twice("q", "q = w", "w"),
        ]
    );
}

/// `astli` gives an assignment by the bits that it joins, and the output of a cell by the nets
/// that it drives.
#[test]
fn a_part_of_an_assignment_and_an_output_on_two_wires_are_connections() {
    let text = "module t (inout wire [1:0] p, output wire r, output wire [1:0] s, input logic a);
      wire w;
      PAD u [1:0] (.IO(p), .Y());
      PAD v (.IO(w), .Y());
      assign r = p;
      assign s = {2{w}};
      MEM m (.CLK(a), .A('0), .Q({p[1], w}));
    endmodule";
    let (wires, notes) = wires(text);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert_eq!(
        wires[4..],
        [
            "attach \"p[0]\" port \"p\" 0..1, port \"r\" 0..1, pin \"u[0]\" \"IO\" 0..1",
            "attach \"p[1]\" port \"p\" 1..2, pin \"u[1]\" \"IO\" 0..1, drive \"m\" \"Q\" 1..2",
            "attach \"s\" port \"s\" 0..1, port \"s\" 1..2, pin \"v\" \"IO\" 0..1, drive \"m\" \"Q\" 0..1",
        ]
    );
}

#[test]
fn an_inout_port_is_one_packed_vector() {
    let text = "module t (inout wire p [1:0], output logic y);
      PAD u (.IO(p[0]), .Y(y));
    endmodule";
    assert_eq!(
        refused(text),
        ["RTL0274 p: the inout port `p` has 2 leaves; an inout port is one packed vector"]
    );
}
