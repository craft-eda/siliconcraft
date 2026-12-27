//! The library cells that the netlist run leaves out: taps, fillers, decaps and antenna diodes,
//! and the ones that must stay (the rule is in `sc_equiv_model::left_out`).
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::{Path, PathBuf};

use crate::common::{checker, job as word_job, netlist_job};
use sc_equiv::codes::EQV0042;
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{NetlistJob, Report, run_frontend, run_netlist};
use sc_equiv::testing::FakeMeter;
use sc_equiv::verdict::RunStatus;

/// `MON` has inputs only, `DEC` no signal pin. The others have to stay in the check: an output, a
/// state in three forms, an `inout` pin, and a pin that is not said to be an input.
const LIB: &str = r#"library (extra) {
  type (two) { base_type : array; data_type : bit; bit_width : 2; bit_from : 1; bit_to : 0; }
  cell (MON) { pin (A) { direction : input; } pin (S) { direction : input; } }
  cell (DEC) { pg_pin (VPWR) { pg_type : primary_power; voltage_name : VPWR; } }
  cell (BOX) { pin (A) { direction : input; } pin (Y) { direction : output; } }
  cell (FLOP) { pin (A) { direction : input; } pin (CK) { direction : input; }
    ff (IQ, IQN) { clocked_on : "CK"; next_state : "A"; } }
  cell (BANK) { pin (A) { direction : input; }
    ff_bank (IQ, IQN, 2) { clocked_on : "A"; next_state : "A"; } }
  cell (STORE) { pin (A) { direction : input; }
    memory () { type : ram; address_width : 1; word_width : 1; } }
  cell (PAD) { pin (A) { direction : input; } pin (P) { direction : inout; } }
  cell (BARE) { pin (A) { capacitance : 1; } }
  cell (BAREBUS) { pin (A) { direction : input; } bus (D) { bus_type : two; } }
}
"#;

/// `TAP` has supply pins only, `SIGTAP` has the same class and a signal pin, `CORE` has supply pins
/// only and the class of a cell with a function.
const LEF: &str = "VERSION 5.8 ;
MACRO TAP
  CLASS CORE WELLTAP ;
  SIZE 1 BY 1 ;
  PIN VPWR DIRECTION INOUT ; USE POWER ; END VPWR
END TAP
MACRO SIGTAP
  CLASS CORE WELLTAP ;
  SIZE 1 BY 1 ;
  PIN VPWR DIRECTION INOUT ; USE POWER ; END VPWR
  PIN A DIRECTION INPUT ; USE SIGNAL ; END A
END SIGTAP
MACRO PLAIN
  CLASS CORE ;
  SIZE 1 BY 1 ;
  PIN VPWR DIRECTION INOUT ; USE POWER ; END VPWR
END PLAIN
END LIBRARY
";

/// The netlist of `net_comb` with the instances `more`.
fn comb(more: &str) -> String {
    format!(
        "module net_comb (a, b, c, y, z);
  input a, b, c;
  output y, z;
  wire t;
  sky130_fd_sc_hd__and2_1 u0 (.A(a), .B(b), .X(t));
  sky130_fd_sc_hd__xor2_1 u1 (.A(t), .B(c), .X(y));
  sky130_fd_sc_hd__nor2_1 u2 (.A(a), .B(b), .Y(z));
{more}
endmodule
"
    )
}

/// The netlist of `net_inert` with the cells `more`: gold has `u_mon` (a `MON`), `u_dec` and
/// `u_tap`.
fn inert(more: &str) -> String {
    format!(
        "module net_inert (a, b, y);
  input a, b;
  output y;
  wire s;
  sky130_fd_sc_hd__xor2_1 g0 (.A(a), .B(b), .X(s));
  sky130_fd_sc_hd__and2_1 g1 (.A(a), .B(b), .X(y));
{more}
endmodule
"
    )
}

const MON: &str = "  MON u_mon (.A(a), .S(s));\n";

fn sky130_lef(cell: &str) -> PathBuf {
    let dir = std::env::var("SC_SKY130_HD").expect("SC_SKY130_HD (run inside nix develop)");
    Path::new(&dir).join(format!("cells/sky130_fd_sc_hd__{cell}.lef"))
}

fn job(dir: &Path, gold: &str, text: &str) -> NetlistJob {
    let mut j = netlist_job(dir, gold, text);
    let (lib, lef) = (dir.join("extra.lib"), dir.join("extra.lef"));
    std::fs::write(&lib, LIB).unwrap();
    std::fs::write(&lef, LEF).unwrap();
    j.liberty.push(lib);
    j.cell_lefs = vec![sky130_lef("tapvpwrvgnd_1"), sky130_lef("fill_2"), lef];
    j
}

fn run_job(j: &NetlistJob) -> Report {
    run_netlist(j, &checker(), &FakeMeter::open())
}

fn run(gold: &str, text: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    run_job(&job(d.path(), gold, text))
}

/// The cells of the verdict: side, kind, cell and count.
fn rows(r: &Report) -> Vec<(&str, &str, &str, u64)> {
    { r.verdict.held().cells.iter() }
        .map(|c| (c.side.as_str(), c.kind.as_str(), &*c.cell, c.count))
        .collect()
}

fn assert_equivalent(r: &Report) {
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
}

/// The run is refused with one diagnostic `code` whose message has `part`.
fn assert_refused(r: &Report, code: &str, part: &str) {
    assert_eq!(r.verdict.status(), RunStatus::Refused, "{part}");
    let found: Vec<&str> = { r.diagnostics.iter() }
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(found.len(), 1, "{code}: {:?}", r.diagnostics);
    assert!(found[0].contains(part), "{}", found[0]);
}

const BACK_END: &str = "  sky130_fd_sc_hd__diode_2 ANT0 (.DIODE(t));
  sky130_fd_sc_hd__diode_2 ANT1 (.DIODE(a));
  sky130_fd_sc_hd__decap_3 d0 ();
  sky130_fd_sc_hd__tapvpwrvgnd_1 w0 ();
  sky130_fd_sc_hd__fill_2 f0 ();
  sky130_fd_sc_hd__fill_2 f1 ();
  sky130_fd_sc_hd__fill_2 f2 ();
";

#[test]
fn a_diode_a_decap_a_tap_and_a_filler_are_left_out_and_counted() {
    let d = tempfile::tempdir().unwrap();
    let r = run_job(&job(d.path(), "net_comb", &comb(BACK_END)));
    assert_equivalent(&r);
    assert_eq!(
        (r.verdict.counts().outputs, r.verdict.counts().proved),
        (2, 2)
    );
    assert_eq!(
        rows(&r),
        [
            ("impl", "supply_only", "sky130_fd_sc_hd__decap_3", 1),
            ("impl", "supply_only", "sky130_fd_sc_hd__fill_2", 3),
            ("impl", "supply_only", "sky130_fd_sc_hd__tapvpwrvgnd_1", 1),
            ("impl", "inputs_only", "sky130_fd_sc_hd__diode_2", 2),
        ]
    );
    let note = { r.diagnostics.iter() }
        .find(|d| *d.code() == EQV0042)
        .expect("EQV0042");
    assert_eq!(
        note.message,
        "7 library cells are left out of the check: \
         1 sky130_fd_sc_hd__decap_3 (impl, supply_only), \
         3 sky130_fd_sc_hd__fill_2 (impl, supply_only), \
         1 sky130_fd_sc_hd__tapvpwrvgnd_1 (impl, supply_only), \
         2 sky130_fd_sc_hd__diode_2 (impl, inputs_only)"
    );
    let verdict = std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap();
    assert!(
        verdict.contains(
            r#"{"cell":"sky130_fd_sc_hd__diode_2","count":2,"kind":"inputs_only","side":"impl"}"#
        ),
        "{verdict}"
    );
    // The LEF files are inputs of the run.
    let hashes = r.verdict.input_hashes();
    assert!(hashes.iter().any(|h| h.0 == "lef:extra.lef"), "{hashes:?}");
}

#[test]
fn a_run_without_such_cells_has_no_note() {
    let r = run("net_comb", &comb(""));
    assert_equivalent(&r);
    assert_eq!(rows(&r), []);
    assert!(r.diagnostics.iter().all(|d| *d.code() != EQV0042));
    assert!(!r.verdict.to_canonical_json().contains("left_out"));
}

#[test]
fn a_cell_with_an_output_a_state_or_an_inout_pin_needs_its_partner() {
    // With a pin and without one: what the instance connects does not say what the cell is.
    let cells = [
        ("BOX", "(.A(a), .Y())"),
        ("BOX", "()"),
        ("BOX", "(.A(a))"),
        ("FLOP", "(.A(a), .CK(b))"),
        ("BANK", "(.A(a))"),
        ("STORE", "(.A(a))"),
        ("PAD", "(.A(a))"),
        ("PAD", "()"),
        ("BAREBUS", "(.A(a))"),
    ];
    for (cell, pins) in cells {
        let r = run("net_comb", &comb(&format!("  {cell} x0 {pins};")));
        let part = "the cell instance `x0` is in impl, gold has no instance of that name";
        assert_refused(&r, "EQV0325", part);
        assert_eq!(rows(&r), [], "{cell}");
    }
}

#[test]
fn a_cell_of_no_library_and_a_lef_cell_with_a_signal_stay_errors() {
    for cell in ["SIGTAP", "PLAIN", "sky130_fd_sc_hd__fill_1", "tapvpwrvgnd"] {
        let r = run("net_comb", &comb(&format!("  {cell} x0 ();")));
        assert_refused(&r, "EQV0408", &format!("instance `x0` of `{cell}`"));
    }
    // Without its LEF the tap is a cell of no library.
    let d = tempfile::tempdir().unwrap();
    let mut j = job(d.path(), "net_comb", &comb("  TAP x0 ();"));
    assert_equivalent(&run_job(&j));
    j.cell_lefs.clear();
    assert_refused(&run_job(&j), "EQV0408", "instance `x0` of `TAP`");
    // A LEF cell has no pin that a netlist can connect.
    let r = run("net_comb", &comb("  TAP x0 (.VPWR(a));"));
    assert_refused(&r, "EQV0409", "no input or output pin `VPWR`");
}

#[test]
fn a_pin_without_a_direction_keeps_the_cell() {
    let r = run("net_comb", &comb("  BARE x0 ();"));
    assert_refused(&r, "EQV0336", "the pin `A` has direction `(none)`");
    assert_eq!(rows(&r), []);
}

#[test]
fn a_macro_with_inputs_only_that_gold_has_is_compared() {
    let r = run("net_inert", &inert(MON));
    assert_equivalent(&r);
    // The two cells of gold without a signal need no partner.
    let gold = [
        ("gold", "supply_only", "DEC", 1),
        ("gold", "supply_only", "TAP", 1),
    ];
    assert_eq!(rows(&r), gold);

    // A wrong net on one pin.
    let r = run("net_inert", &inert("  MON u_mon (.A(a), .S(y));"));
    assert_eq!(r.verdict.status(), RunStatus::Different);
    let wrong: Vec<&str> = { r.verdict.bits().iter() }
        .filter(|b| b.status == sc_equiv::verdict::BitStatus::Different)
        .map(|b| b.port.as_str())
        .collect();
    assert_eq!(wrong, ["inst:u_mon.S"], "{:?}", r.diagnostics);

    // The macro is not there, or under another name, or an antenna diode has its name.
    let part = "the cell instance `u_mon` is in gold, impl has no instance of that name";
    assert_refused(&run("net_inert", &inert("")), "EQV0325", part);
    let other = MON.replace("u_mon", "u_mon_1");
    assert_refused(&run("net_inert", &inert(&other)), "EQV0325", part);
    let diode = "  sky130_fd_sc_hd__diode_2 u_mon (.DIODE(a));";
    let r = run("net_inert", &inert(diode));
    let codes: Vec<&str> = r.diagnostics.iter().map(|d| d.code().as_str()).collect();
    assert!(codes.contains(&"EQV0327"), "{:?}", r.diagnostics);
    // An open pin is a difference of the pins.
    let r = run("net_inert", &inert("  MON u_mon (.A(a));"));
    assert_refused(
        &r,
        "EQV0323",
        "`S` of the cell instance `u_mon` is in gold only",
    );

    // One that only the netlist has is left out, and so are its cells without a signal.
    let more = format!("{MON}  MON u_new (.A(b), .S(y));\n  DEC u_dec ();\n  DEC u_dec2 ();");
    let r = run("net_inert", &inert(&more));
    assert_equivalent(&r);
    let imp = [
        ("impl", "supply_only", "DEC", 2),
        ("impl", "inputs_only", "MON", 1),
    ];
    assert_eq!(rows(&r), [&gold[..], &imp[..]].concat());
}

#[test]
fn a_short_next_to_a_diode_is_different() {
    // `u1` reads `s`. The wire joins it to `t`, or to `c` as gold has it. The diode is on either of
    // the two nets.
    for net in ["s", "t"] {
        let joined = |to: &str| {
            let text = comb(&format!(
                "  wire s;\n  assign s = {to};\n  sky130_fd_sc_hd__diode_2 ANT (.DIODE({net}));"
            ));
            run("net_comb", &text.replace(".B(c)", ".B(s)"))
        };
        let r = joined("t");
        assert_eq!(r.verdict.status(), RunStatus::Different, "{net}");
        let wrong: Vec<&str> = { r.verdict.bits().iter() }
            .filter(|b| b.status == sc_equiv::verdict::BitStatus::Different)
            .map(|b| b.port.as_str())
            .collect();
        assert_eq!(wrong, ["y"], "{net}");
        assert_eq!(rows(&r).len(), 1);
        let r = joined("c");
        assert_equivalent(&r);
        assert_eq!(rows(&r).len(), 1);
    }
}

#[test]
fn two_drivers_next_to_a_diode_are_found() {
    let diode = "  sky130_fd_sc_hd__diode_2 ANT (.DIODE(s));\n";
    // A wire that joins two driven nets.
    let two = comb(&format!(
        "  wire s;\n  assign s = t;\n  assign s = c;\n{diode}"
    ));
    assert_refused(
        &run("net_comb", &two),
        "EQV0410",
        "`s` already has a driver",
    );
    let driven = comb("  assign t = c;\n  sky130_fd_sc_hd__diode_2 ANT (.DIODE(t));\n");
    assert_refused(
        &run("net_comb", &driven),
        "EQV0410",
        "`t` already has a driver",
    );
    // A net that no declaration declares.
    let none = comb("  sky130_fd_sc_hd__diode_2 ANT (.DIODE(nowhere));\n");
    assert_refused(&run("net_comb", &none), "EQV0403", "`nowhere`");
}

#[test]
fn a_diode_on_a_clock_net_is_left_out() {
    let text = "module net_ff (clk_i, rst_ni, d_i, q_o);
  input clk_i, rst_ni, d_i;
  output q_o;
  wire n, ck;
  sky130_fd_sc_hd__clkbuf_1 b0 (.A(clk_i), .X(ck));
  sky130_fd_sc_hd__diode_2 ANT0 (.DIODE(ck));
  sky130_fd_sc_hd__diode_2 ANT1 (.DIODE(clk_i));
  sky130_fd_sc_hd__xor2_1 x0 (.A(q_o), .B(d_i), .X(n));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(ck), .D(n), .RESET_B(rst_ni), .Q(q_o));
endmodule
";
    let clocked = |text: &str| {
        let d = tempfile::tempdir().unwrap();
        let mut j = job(d.path(), "net_ff", text);
        j.clock = ClockSpec::One {
            port: "clk_i".to_owned(),
            edge: Edge::Pos,
        };
        j.resets = vec![("rst_ni".to_owned(), Level::Low)];
        run_job(&j)
    };
    let r = clocked(text);
    assert_equivalent(&r);
    let diodes = ("impl", "inputs_only", "sky130_fd_sc_hd__diode_2", 2);
    assert_eq!(rows(&r), [diodes]);
    // A cell with an output that reads the clock stays an error.
    let r = clocked(&text.replace(
        "sky130_fd_sc_hd__diode_2 ANT0 (.DIODE(ck))",
        "BOX x (.A(ck))",
    ));
    assert_eq!(r.verdict.status(), RunStatus::Refused);
}

/// The frontend adds no cell, so a cell with inputs only that gold does not have is an error of it.
#[test]
fn the_word_ir_keeps_a_cell_with_inputs_only() {
    let run = |inst: &str| {
        let word = format!(
            "sc.word 1\nlibrary \"MON\" {{\n  %0 = input \"A\" : i1\n  %1 = input \"S\" : i1\n}}\n\
             module \"net_comb\" {{\n  %0 = input \"a\" : i1\n  %1 = input \"b\" : i1\n  \
             %2 = input \"c\" : i1\n  %3 = and %0, %1 : i1\n  %4 = xor %3, %2 : i1\n  \
             %5 = or %0, %1 : i1\n  %6 = not %5 : i1\n{inst}  output \"y\" %4\n  \
             output \"z\" %6\n}}\n"
        );
        let d = tempfile::tempdir().unwrap();
        let mut j = word_job(d.path(), "net_comb", &word);
        let lib = d.path().join("extra.lib");
        std::fs::write(&lib, LIB).unwrap();
        j.liberty = vec![lib];
        run_frontend(&j, &checker(), &FakeMeter::open())
    };
    assert_equivalent(&run(""));
    let r = run("  inst \"MON\" \"x0\" (%0, %3)\n");
    let part = "the cell instance `x0` is in impl, gold has no instance of that name";
    assert_refused(&r, "EQV0325", part);
}
