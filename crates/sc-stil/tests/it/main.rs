//! Integration tests of the STIL model, writer and test parser.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::doc_markdown,
    reason = "test code"
)]

mod parse;
mod write;

use sc_stil::{Assign, Block, Dir, Protocol, ScanCell, ScanChain, Signal, Timing, Value, Vector};

fn sig(name: &str, dir: Dir) -> Signal {
    Signal {
        name: name.into(),
        dir,
    }
}

fn set(t: &str, v: Value) -> Assign {
    Assign {
        target: t.into(),
        value: v,
    }
}

/// A protocol with one chain of three cells, the middle one inverted, one clock and a held
/// input, with its signals and assignments in a scrambled order.
pub(crate) fn sample() -> Protocol {
    Protocol {
        title: "scan protocol of top".into(),
        signals: vec![
            sig("so0", Dir::Out),
            sig("si0", Dir::In),
            sig("scan_en", Dir::In),
            sig("rst_n", Dir::In),
            sig("clk", Dir::In),
        ],
        timing: Timing {
            table: "_default_WFT_".into(),
            period_ps: 100_000,
            strobe_ps: 25_000,
            rise_ps: 50_000,
            fall_ps: 75_000,
            clocks: vec!["clk".into()],
        },
        chains: vec![ScanChain {
            name: "chain0".into(),
            scan_in: "si0".into(),
            scan_out: "so0".into(),
            scan_enable: "scan_en".into(),
            master_clocks: vec!["clk".into()],
            cells: vec![
                ScanCell {
                    name: "ff0".into(),
                    inverted: false,
                    input_inverted: false,
                },
                ScanCell {
                    name: "u1/ff1".into(),
                    inverted: true,
                    input_inverted: false,
                },
                ScanCell {
                    name: "ff2".into(),
                    inverted: false,
                    input_inverted: false,
                },
            ],
        }],
        macros: vec![Block {
            name: "test_setup".into(),
            condition: vec![set("clk", Value::Zero)],
            vectors: vec![Vector {
                shift: false,
                assigns: vec![set("scan_en", Value::Zero), set("rst_n", Value::One)],
            }],
        }],
        procedures: vec![Block {
            name: "load_unload".into(),
            condition: vec![set("clk", Value::Zero)],
            vectors: vec![
                Vector {
                    shift: false,
                    assigns: vec![set("scan_en", Value::One)],
                },
                Vector {
                    shift: true,
                    assigns: vec![
                        set("clk", Value::Pulse),
                        set("_so", Value::Scan),
                        set("_si", Value::Scan),
                    ],
                },
            ],
        }],
    }
}
