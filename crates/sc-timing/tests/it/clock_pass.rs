//! The static rule "a clock passes a cell from one pin to another" is `Master::clock_pass`; the
//! packed library is the timer's copy of it. On every cell of the sky130
//! and ASAP7 libraries it matches what the timer decided before, and gives what the cell names
//! say (needs `SC_SKY130_HD` and `SC_ASAP7`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_core::id::LibCellId;
use craft_db::library::{ClockPass, PinDirection};
use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{FitKnobs, LibInputs, SourceFile, TechRc, build_multi_rc};
use sc_timing::delay::PackedLib;

fn asap7() -> LibSet {
    let file = |name: &str| {
        let path = craft_testdata::asap7().join(name);
        SourceFile {
            bytes: std::fs::read(&path).unwrap(),
            path: path.display().to_string(),
        }
    };
    let inputs = LibInputs {
        liberty: file("asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib"),
        tech_lef: file("asap7_tech_1x_201209.lef"),
        cell_lefs: vec![file("asap7sc7p5t_28_R_1x_220121a.lef")],
    };
    let more = [
        "asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120.lib",
        "asap7sc7p5t_AO_RVT_TT_nldm_211120.lib",
        "asap7sc7p5t_OA_RVT_TT_nldm_211120.lib",
        "asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib",
    ]
    .map(file);
    let built = build_multi_rc(
        &inputs,
        &more,
        &FitKnobs::default(),
        &TechRc::default(),
        "test",
    )
    .unwrap();
    let lib = LoadedLib {
        path: "asap7".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

/// What the cell name says its pin pair is, if it says: buffers, inverters, clock gates.
fn named(name: &str) -> Option<ClockPass> {
    let short = name.rsplit("__").next().unwrap();
    let kind =
        short.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_' || c == 'x' || c == 'p');
    match kind.to_ascii_lowercase().as_str() {
        "buf" | "clkbuf" | "clkdlybuf" | "dlygate" | "dlymetal" | "bufbuf" => {
            Some(ClockPass::Passes)
        }
        "inv" | "clkinv" | "clkinvlp" => Some(ClockPass::Inverts),
        _ => None,
    }
}

fn check(set: &LibSet) -> [usize; 4] {
    let (packed, _) = PackedLib::build(set).unwrap();
    let mut seen = [0usize; 4];
    for raw in 0..set.cell_count() {
        let id = LibCellId::new(raw);
        let m = set.master(id);
        let n = u16::try_from(m.pins.len()).unwrap();
        for (arc, rec) in m.arcs.iter().zip(packed.arcs_of(id)) {
            // The timer: the pass of every arc is that of its pins.
            assert_eq!(rec.clock_pass, m.clock_pass(arc.from, arc.to), "{}", m.name);
        }
        for to in 0..n {
            // The trace and the clock tree: one source pin at most, and the names agree.
            let src: Vec<_> = (0..n)
                .filter_map(|f| m.clock_pass(f, to).map(|p| (f, p)))
                .collect();
            assert!(src.len() <= 1, "{}", m.name);
            for &(f, p) in &src {
                seen[p as usize] += 1;
                assert_eq!(m.pins[usize::from(f)].direction, PinDirection::Input);
                assert_eq!(m.pins[usize::from(to)].direction, PinDirection::Output);
            }
            if let Some(want) = named(&m.name)
                && m.pins[usize::from(to)].direction == PinDirection::Output
            {
                let got = src.first().map(|s| s.1);
                assert_eq!(got, Some(want), "{}: -> {to}", m.name);
            }
        }
        seen[3] += usize::from(m.repeater().is_some());
    }
    seen
}

#[test]
fn the_three_users_read_the_pass_rule_on_sky130() {
    let seen = check(crate::common::sky130());
    assert!(seen[..3].iter().all(|&n| n > 0), "{seen:?}");
}

#[test]
fn the_three_users_read_the_pass_rule_on_asap7() {
    let seen = check(&asap7());
    assert!(seen[..3].iter().all(|&n| n > 0), "{seen:?}");
}

/// Where a clock at a pin is and where it goes on to by `Master::is_clock_pin` and
/// `Master::clock_goes_to`, by hand from the arcs of the library: a clock pin of a register, a
/// latch and a clock gate, a data pin and a data arc of a latch, which end it, the data and the
/// enable of a three-state buffer, an asynchronous pin, a mux select and a cell of two outputs.
#[test]
fn the_pins_of_a_clock_on_sky130() {
    let set = crate::common::sky130();
    let at = |cell: &str, pin: &str| {
        let m = set.master(set.cell(&format!("sky130_fd_sc_hd__{cell}")).unwrap());
        let ix = m.pins.iter().position(|p| p.name == pin).unwrap();
        let ix = u16::try_from(ix).unwrap();
        let to: Vec<&str> = m
            .clock_goes_to(ix)
            .into_iter()
            .map(|o| m.pins[usize::from(o)].name.as_str())
            .collect();
        (m.is_clock_pin(ix), to.join(" "))
    };
    for (cell, pin, clock_pin, to) in [
        ("dfrtp_1", "CLK", true, ""),
        ("dfrtp_1", "D", false, ""),
        ("dfrtp_1", "RESET_B", false, ""),
        ("dlxtp_1", "GATE", true, ""),
        ("dlxtp_1", "D", false, ""),
        ("dlclkp_1", "CLK", true, "GCLK"),
        ("dlclkp_1", "GATE", false, ""),
        ("ebufn_1", "A", false, "Z"),
        ("ebufn_1", "TE_B", false, ""),
        ("mux2_1", "S", false, "X"),
        ("ha_1", "A", false, "COUT SUM"),
        ("buf_1", "A", false, "X"),
        ("nand2_1", "Y", false, ""),
    ] {
        assert_eq!(at(cell, pin), (clock_pin, to.to_owned()), "{cell}/{pin}");
    }
}
