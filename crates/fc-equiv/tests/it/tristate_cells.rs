//! Library cells on nets that can be without a drive: the output of a cell without `three_state`
//! always drives, so no such cell hands on a z, and a z at its input is refused (`EQV0311`). The Liberty file
//! is that of sky130 (`SC_SKY130_HD`, which `nix develop` sets).
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common::{checker, netlist_job};
use fc_equiv::run::{Report, run_netlist};
use fc_equiv::testing::FakeMeter;
use fc_equiv::verdict::{BitStatus, RunStatus};

fn run(gold: &str, text: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    let j = netlist_job(d.path(), gold, text);
    run_netlist(&j, &checker(), &FakeMeter::open())
}

/// The errors of a run, for the message of a failed assertion.
fn errors(r: &Report) -> Vec<String> {
    { r.diagnostics.iter() }
        .filter(|d| d.severity() == craft_api::diag::Severity::Error)
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect()
}

/// The netlist of `tristate_driver` with the three-state buffer on the net `t` and the cells `more`.
fn port(driver: &str, more: &str) -> Report {
    run(
        "tristate_driver",
        &format!(
            "module tristate_driver (en, d, s, y, n_o);
  input en, d, s;
  output y, n_o;
  wire t, u, en_n;
  sky130_fd_sc_hd__and2_1 l (.A(d), .B(s), .X(n_o));
  {driver}
  {more}
endmodule
"
        ),
    )
}

const EBUFN: &str = "sky130_fd_sc_hd__inv_1 i (.A(en), .Y(en_n));
  sky130_fd_sc_hd__ebufn_1 b (.A(d), .TE_B(en_n), .Z(t));";

fn assert_z_refused(r: &Report, what: &str) {
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{what}: {:?}",
        errors(r)
    );
    let found = errors(r).iter().any(|e| e.starts_with("EQV0311"));
    assert!(found, "{what}: {:?}", errors(r));
}

#[test]
fn a_three_state_cell_drives_as_the_rtl_does() {
    for more in ["assign y = t;", "assign u = t; assign y = u;"] {
        let r = port(EBUFN, more);
        assert_eq!(
            r.verdict.status(),
            RunStatus::Equivalent,
            "{:?}",
            errors(&r)
        );
    }
    // A buffer in front of the driver reads no z.
    let r = port(
        &EBUFN.replace(".A(d)", ".A(u)"),
        "sky130_fd_sc_hd__buf_1 p (.A(d), .X(u)); assign y = t;",
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        errors(&r)
    );
    // The enable of the driver without its inverter.
    let r = port(&EBUFN.replace("TE_B(en_n)", "TE_B(en)"), "assign y = t;");
    assert_eq!(r.verdict.status(), RunStatus::Different, "{:?}", errors(&r));
    // A cell that always drives.
    let r = port("", "sky130_fd_sc_hd__buf_1 b (.A(d), .X(y));");
    assert_eq!(r.verdict.status(), RunStatus::Different, "{:?}", errors(&r));
    let bits: Vec<_> = { r.verdict.bits().iter() }
        .filter(|b| b.status == BitStatus::Different)
        .map(|b| b.bit.as_str())
        .collect();
    assert_eq!(bits, ["y.en"]);
}

#[test]
fn no_cell_that_copies_its_input_hands_on_a_z() {
    let mut passed = Vec::new();
    for cell in [
        "sky130_fd_sc_hd__buf_1 c (.A(t), .X(y));",
        "sky130_fd_sc_hd__clkbuf_1 c (.A(t), .X(y));",
        "sky130_fd_sc_hd__dlygate4sd1_1 c (.A(t), .X(y));",
        "sky130_fd_sc_hd__inv_1 c (.A(t), .Y(u)); sky130_fd_sc_hd__inv_1 e (.A(u), .Y(y));",
        "sky130_fd_sc_hd__and2_1 c (.A(t), .B(1'b1), .X(y));",
        "sky130_fd_sc_hd__and2_1 c (.A(t), .B(t), .X(y));",
        "sky130_fd_sc_hd__or2_1 c (.A(t), .B(1'b0), .X(y));",
        "sky130_fd_sc_hd__or2_1 c (.A(t), .B(t), .X(y));",
        "sky130_fd_sc_hd__xor2_1 c (.A(t), .B(1'b0), .X(y));",
        "sky130_fd_sc_hd__mux2_1 c (.A0(t), .A1(d), .S(1'b0), .X(y));",
        "sky130_fd_sc_hd__mux2_1 c (.A0(t), .A1(t), .S(s), .X(y));",
        "sky130_fd_sc_hd__ebufn_1 c (.A(t), .TE_B(1'b0), .Z(y));",
        "sky130_fd_sc_hd__ebufn_1 c (.A(t), .TE_B(en_n), .Z(y));",
        // The buffer in front of an `assign`.
        "sky130_fd_sc_hd__buf_1 c (.A(t), .X(u)); assign y = u;",
    ] {
        let r = port(EBUFN, cell);
        if !errors(&r).iter().any(|e| e.starts_with("EQV0311")) {
            passed.push((cell, r.verdict.status()));
        }
    }
    assert!(passed.is_empty(), "{passed:#?}");
    // An open input of a buffer is a net without a driver.
    let open = "sky130_fd_sc_hd__buf_1 c (.A(), .X(y));";
    assert_z_refused(&port("", open), open);
}

/// The netlist of `tristate_cells` with the driver of `f_o`.
fn cells(f: &str) -> Report {
    run(
        "tristate_cells",
        &format!(
            "module tristate_cells (en_n, d, t_o, f_o);
  input en_n, d;
  output t_o, f_o;
  sky130_fd_sc_hd__ebufn_2 a (.A(d), .TE_B(en_n), .Z(t_o));
  {f}
endmodule
"
        ),
    )
}

#[test]
fn a_cell_of_the_rtl_drives_an_unknown_value_for_a_floating_input() {
    // The output of the buffer is driven and x: any driven value is right for it, no drive is not.
    for f in [
        "sky130_fd_sc_hd__buf_1 b (.A(d), .X(f_o));",
        "sky130_fd_sc_hd__conb_1 b (.HI(f_o), .LO());",
    ] {
        let r = cells(f);
        // Every bit of `f_o` is x in gold.
        let bad = { r.verdict.bits().iter() }
            .filter(|b| b.status == BitStatus::Different)
            .count();
        assert_eq!(bad, 0, "{f}: {:?}", errors(&r));
        assert_ne!(
            r.verdict.status(),
            RunStatus::Refused,
            "{f}: {:?}",
            errors(&r)
        );
    }
    let r = cells("");
    assert_eq!(r.verdict.status(), RunStatus::Different, "{:?}", errors(&r));
}

#[test]
fn a_buffer_of_the_rtl_on_a_three_state_net_is_refused() {
    let text = "module tristate_buffer (en_n, d, y);
  input en_n, d;
  output y;
  sky130_fd_sc_hd__ebufn_1 a (.A(d), .TE_B(en_n), .Z(y));
endmodule
";
    assert_z_refused(&run("tristate_buffer", text), "gold");
}

#[test]
fn several_three_state_cells_on_one_net_are_refused() {
    // Gold resolves two drivers; the netlist mapping takes one driver for each net bit.
    let text = "module tristate_two (ea, eb, a, b, bus);
  input ea, eb;
  input [3:0] a, b;
  output [3:0] bus;
  sky130_fd_sc_hd__ebufn_1 x (.A(a[0]), .TE_B(ea), .Z(bus[0]));
  sky130_fd_sc_hd__ebufn_1 y (.A(b[0]), .TE_B(eb), .Z(bus[0]));
endmodule
";
    let r = run("tristate_two", text);
    assert_eq!(r.verdict.status(), RunStatus::Refused, "{:?}", errors(&r));
    assert!(errors(&r)[0].starts_with("EQV0410"), "{:?}", errors(&r));
}
