//! Integration tests of the SDF model, writer and test parser.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::doc_markdown,
    clippy::too_many_lines,
    clippy::assert_is_empty,
    reason = "test code"
)]

mod codes;
mod parse;
mod write;

use sc_sdf::{
    Cell, CheckKind, Divider, Edge, Entry, Header, Instance, PortSpec, PortTchk, RValue, Sdf,
    TimeScale, TimingCheck,
};

/// A triple in picoseconds.
pub(crate) fn t(min: f64, typ: f64, max: f64) -> RValue {
    RValue::Triple {
        min: Some(min),
        typ: Some(typ),
        max: Some(max),
    }
}

pub(crate) fn port(name: &str) -> PortSpec {
    PortSpec {
        edge: None,
        port: name.into(),
    }
}

pub(crate) fn edge(e: Edge, name: &str) -> PortSpec {
    PortSpec {
        edge: Some(e),
        port: name.into(),
    }
}

pub(crate) fn tp(spec: PortSpec) -> PortTchk {
    PortTchk { spec, cond: None }
}

pub(crate) fn tpc(spec: PortSpec, cond: &str) -> PortTchk {
    PortTchk {
        spec,
        cond: Some(cond.into()),
    }
}

pub(crate) fn check(
    kind: CheckKind,
    data: Option<PortTchk>,
    reference: PortTchk,
    values: Vec<RValue>,
) -> TimingCheck {
    TimingCheck {
        kind,
        data,
        reference,
        scond: None,
        ccond: None,
        values,
    }
}

pub(crate) fn iopath(cond: Option<&str>, input: PortSpec, out: &str, values: Vec<RValue>) -> Entry {
    Entry::IoPath {
        cond: cond.map(Into::into),
        input,
        output: out.into(),
        values,
    }
}

pub(crate) fn header() -> Header {
    Header {
        design: Some("small".into()),
        vendor: Some("SiliconCraft".into()),
        program: Some("sc-sdf".into()),
        program_version: Some("0.0.0".into()),
        divider: Divider::Slash,
        voltage: Some(t(1.95, 1.8, 1.65)),
        process: Some("typical".into()),
        temperature: Some(t(-40.0, 25.0, 125.0)),
        timescale: TimeScale::NS,
    }
}

/// A file with one cell of `entries`, plain header, values in the unit of `timescale`.
pub(crate) fn one(entries: Vec<Entry>) -> Sdf {
    Sdf {
        header: Header {
            voltage: None,
            temperature: None,
            ..header()
        },
        cells: vec![Cell {
            celltype: "cell".into(),
            instance: Instance::Path("u1".into()),
            entries,
        }],
    }
}

pub(crate) fn text(sdf: &Sdf) -> String {
    let mut out = Vec::new();
    sc_sdf::write(sdf, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// An inverter, a NAND with conditional paths, a flop with every check and the top with
/// interconnects. Values in picoseconds.
pub(crate) fn sample() -> Sdf {
    let clk = || edge(Edge::Posedge, "CLK");
    let rst = || edge(Edge::Posedge, "RESET_B");
    let mut setuphold_ccond = check(
        CheckKind::SetupHold,
        Some(tp(port("D"))),
        tp(edge(Edge::Negedge, "CLK")),
        vec![t(115.0, 135.0, 165.0), t(-10.0, 0.0, 10.0)],
    );
    setuphold_ccond.ccond = Some("RESET_B".into());
    let flop = vec![
        iopath(
            None,
            clk(),
            "Q",
            vec![t(250.0, 310.0, 420.0), t(260.0, 330.0, 450.0)],
        ),
        Entry::Check(check(
            CheckKind::Setup,
            Some(tp(port("D"))),
            tp(clk()),
            vec![t(110.0, 130.0, 160.0)],
        )),
        Entry::Check(check(
            CheckKind::Hold,
            Some(tp(port("D"))),
            tp(clk()),
            vec![t(0.0, 5.0, 10.0)],
        )),
        Entry::Check(check(
            CheckKind::SetupHold,
            Some(tpc(port("D"), "~RESET_B")),
            tp(clk()),
            vec![t(110.0, 130.0, 160.0), t(-10.0, 0.0, 10.0)],
        )),
        Entry::Check(setuphold_ccond),
        Entry::Check(check(
            CheckKind::Recovery,
            Some(tp(rst())),
            tp(clk()),
            vec![t(50.0, 60.0, 80.0)],
        )),
        Entry::Check(check(
            CheckKind::Removal,
            Some(tp(rst())),
            tp(clk()),
            vec![t(30.0, 40.0, 55.0)],
        )),
        Entry::Check(check(
            CheckKind::RecRem,
            Some(tp(rst())),
            tp(clk()),
            vec![t(50.0, 60.0, 80.0), t(30.0, 40.0, 55.0)],
        )),
        Entry::Check(check(
            CheckKind::Width,
            None,
            tp(clk()),
            vec![t(400.0, 450.0, 500.0)],
        )),
        Entry::Check(check(
            CheckKind::Width,
            None,
            tpc(edge(Edge::Negedge, "CLK"), "RESET_B"),
            vec![t(380.0, 430.0, 480.0)],
        )),
        Entry::Check(check(
            CheckKind::Period,
            None,
            tp(clk()),
            vec![t(1500.0, 1600.0, 1700.0)],
        )),
    ];
    Sdf {
        header: header(),
        cells: vec![
            Cell {
                celltype: "sky130_fd_sc_hd__inv_1".into(),
                instance: Instance::Path("u_inv".into()),
                entries: vec![iopath(
                    None,
                    port("A"),
                    "Y",
                    vec![t(12.0, 15.0, 21.0), t(8.0, 11.0, 16.0)],
                )],
            },
            Cell {
                celltype: "sky130_fd_sc_hd__nand2_1".into(),
                instance: Instance::Path("u_nand".into()),
                entries: vec![
                    iopath(
                        Some("B"),
                        port("A"),
                        "Y",
                        vec![t(20.0, 25.0, 33.0), t(18.0, 22.0, 30.0)],
                    ),
                    iopath(
                        Some("~B"),
                        port("A"),
                        "Y",
                        vec![t(22.0, 28.0, 36.0), t(19.0, 24.0, 31.0)],
                    ),
                    iopath(
                        Some("A"),
                        port("B"),
                        "Y",
                        vec![t(21.0, 26.0, 34.0), t(17.0, 21.0, 29.0)],
                    ),
                ],
            },
            Cell {
                celltype: "sky130_fd_sc_hd__dfrtp_1".into(),
                instance: Instance::Path("core/u_ff".into()),
                entries: flop,
            },
            Cell {
                celltype: "small".into(),
                instance: Instance::Top,
                entries: vec![
                    Entry::Interconnect {
                        from: "u_inv/Y".into(),
                        to: "u_nand/A".into(),
                        values: vec![t(5.0, 6.0, 8.0)],
                    },
                    Entry::Interconnect {
                        from: "u_nand/Y".into(),
                        to: "core/u_ff/D".into(),
                        values: vec![t(7.0, 9.0, 12.0), t(6.0, 8.0, 11.0)],
                    },
                ],
            },
        ],
    }
}
