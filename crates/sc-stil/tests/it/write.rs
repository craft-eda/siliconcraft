//! The writer: layout, order, quoting and times.

use sc_stil::{Dir, Signal, write};

use crate::sample;

#[test]
fn the_text_of_a_protocol_is_as_written_here() {
    let text = write(&sample());
    let want = r#"STIL 1.0 { Design 2005; }

Header {
    Title "scan protocol of top";
}

Signals {
    "clk" In;
    "rst_n" In;
    "scan_en" In;
    "si0" In;
    "so0" Out;
}

SignalGroups {
    "_pi" = '"clk" + "rst_n" + "scan_en" + "si0"';
    "_po" = '"so0"';
    "_si" = '"si0"';
    "_so" = '"so0"';
}

Timing {
    WaveformTable "_default_WFT_" {
        Period '100ns';
        Waveforms {
            "_pi" { 0 { '0ns' D; } 1 { '0ns' U; } }
            "_po" { X { '0ns' X; } L { '0ns' X; '25ns' L; } H { '0ns' X; '25ns' H; } }
            "clk" { P { '0ns' D; '50ns' U; '75ns' D; } }
        }
    }
}

ScanStructures {
    ScanChain "chain0" {
        ScanLength 3;
        ScanIn "si0";
        ScanOut "so0";
        ScanInversion 1;
        ScanEnable "scan_en";
        ScanMasterClock "clk";
        ScanCells "ff0" "u1/ff1" !"ff2";
    }
}

Procedures {
    "load_unload" {
        W "_default_WFT_";
        C {
            "clk" = 0;
        }
        V {
            "scan_en" = 1;
        }
        Shift {
            V {
                "_si" = #;
                "_so" = #;
                "clk" = P;
            }
        }
    }
}

MacroDefs {
    "test_setup" {
        W "_default_WFT_";
        C {
            "clk" = 0;
        }
        V {
            "rst_n" = 1;
            "scan_en" = 0;
        }
    }
}
"#;
    assert_eq!(text, want);
}

#[test]
fn the_order_of_the_input_does_not_change_the_text() {
    let a = sample();
    let mut b = sample();
    b.signals.reverse();
    b.procedures[0].vectors[1].assigns.reverse();
    b.timing.clocks.reverse();
    assert_eq!(write(&a), write(&b));
}

#[test]
fn a_quote_and_a_backslash_in_a_name_are_escaped() {
    let mut p = sample();
    p.signals.push(Signal {
        name: r#"a"b\c"#.into(),
        dir: Dir::In,
    });
    let text = write(&p);
    assert!(text.contains(r#""a\"b\\c" In;"#), "{text}");
}

#[test]
fn a_time_is_exact_in_ns_or_ps() {
    let mut p = sample();
    p.timing.period_ps = 12_345;
    p.timing.strobe_ps = 3_000;
    p.timing.rise_ps = 6_172;
    p.timing.fall_ps = 9_000;
    let text = write(&p);
    assert!(text.contains("Period '12345ps';"), "{text}");
    assert!(text.contains("'3ns' L;"), "{text}");
    assert!(
        text.contains("P { '0ns' D; '6172ps' U; '9ns' D; }"),
        "{text}"
    );
}

#[test]
fn a_protocol_without_chains_or_blocks_has_only_its_signals_and_timing() {
    let mut p = sample();
    p.chains.clear();
    p.macros.clear();
    p.procedures.clear();
    let text = write(&p);
    assert!(!text.contains("ScanStructures"), "{text}");
    assert!(!text.contains("Procedures"), "{text}");
    assert!(!text.contains("MacroDefs"), "{text}");
    assert!(!text.contains("\"_si\""), "{text}");
    assert!(text.contains("\"_po\" = '\"so0\"';"), "{text}");
    assert!(text.ends_with("}\n"), "{text:?}");
}

#[test]
fn the_mark_is_on_the_cell_after_an_inverting_cell_and_the_parity_is_the_scan_inversion() {
    let mut p = sample();
    // Cells ff0, u1/ff1, ff2 with inversions at ff0 and ff2: marks on u1/ff1 only (the
    // inversion of the last cell shows in ScanInversion), parity 0.
    p.chains[0].cells[0].inverted = true;
    p.chains[0].cells[1].inverted = false;
    p.chains[0].cells[2].inverted = true;
    let text = write(&p);
    assert!(
        text.contains("ScanCells \"ff0\" !\"u1/ff1\" \"ff2\";"),
        "{text}"
    );
    assert!(text.contains("ScanInversion 0;"), "{text}");
    // Only the last cell inverts: no mark at all, parity 1.
    p.chains[0].cells[0].inverted = false;
    p.chains[0].cells[2].inverted = true;
    let text = write(&p);
    assert!(
        text.contains("ScanCells \"ff0\" \"u1/ff1\" \"ff2\";"),
        "{text}"
    );
    assert!(text.contains("ScanInversion 1;"), "{text}");
}

#[test]
fn a_cell_that_inverts_in_front_of_its_state_takes_the_mark_itself() {
    let mut p = sample();
    for c in &mut p.chains[0].cells {
        c.inverted = false;
    }
    // ff0 and ff2 invert in front of their states: marks on both, parity 0.
    p.chains[0].cells[0].input_inverted = true;
    p.chains[0].cells[2].input_inverted = true;
    let text = write(&p);
    assert!(
        text.contains("ScanCells !\"ff0\" \"u1/ff1\" !\"ff2\";"),
        "{text}"
    );
    assert!(text.contains("ScanInversion 0;"), "{text}");
    // u1/ff1 inverts behind its state as well: the two inversions on the way into ff2 cancel.
    p.chains[0].cells[1].inverted = true;
    let text = write(&p);
    assert!(
        text.contains("ScanCells !\"ff0\" \"u1/ff1\" \"ff2\";"),
        "{text}"
    );
    assert!(text.contains("ScanInversion 1;"), "{text}");
}
