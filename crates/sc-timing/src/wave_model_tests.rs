//! Tests of `timing.net_model = waveform` through the timer, on the hand library of
//! `timer_tests`: the inverter has a waveform `t = 7 + 0.1 s + 4 c v` (ps, fF) for both edges
//! on the slew axis of the tables and a load axis that starts at `load_lo`; the flops have none.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "hand values in numeric tests"
)]

use sc_api::diag::Severity;
use sc_db::library::{DriverWaves, WaveSource};
use sc_db::{LibSet, PortDir, Snapshot};

use crate::knobs::TimingKnobs;
use crate::timer::tests::{HEAD, SC, at, close2, design_db_in, knobs, libs_edit, timer_with};
use crate::types::El;

fn wave_libs(load_lo: f64) -> LibSet {
    let slews = [0.0, 50.0, 200.0];
    let loads = [load_lo, 5.0, 50.0];
    let levels = [0.1, 0.2, 0.3, 0.5, 0.65, 0.8, 0.9];
    let mut time = Vec::new();
    let mut current = Vec::new();
    for s in slews {
        for c in loads {
            for v in levels {
                time.push(7.0 + 0.1 * s + 4.0 * c * v);
                current.push(1.0);
            }
        }
    }
    let w = DriverWaves {
        slew: slews.to_vec(),
        load: loads.to_vec(),
        levels: levels.to_vec(),
        time,
        current,
        reference: vec![0.0; slews.len()],
        swing: 1.0,
        source: WaveSource::Ccs,
    };
    libs_edit(|l| {
        let inv = l.masters.iter_mut().find(|m| m.name == "INV").unwrap();
        for a in &mut inv.arcs {
            let t = std::sync::Arc::make_mut(&mut a.tables);
            t.rise_wave = Some(w.clone());
            t.fall_wave = Some(w.clone());
        }
    })
}

fn wave_loop(load_lo: f64) -> Snapshot {
    design_db_in(
        wave_libs(load_lo),
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_b"), ("Q", "n_a")],
            ),
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_c"), ("Q", "n_d")],
            ),
            ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    )
    .snapshot()
}

fn model(m: &str) -> TimingKnobs {
    TimingKnobs {
        net_model: m.to_owned(),
        ..knobs()
    }
}

/// An arc with a waveform is read through it (the output slew of the inverter is the time
/// between its 20 and 80 percent points), and the arcs with none (the flops) are timed as with
/// `ceff` and counted in one note with their nets.
#[test]
fn the_waveform_model_reads_the_waveform_and_counts_the_arcs_without_one() {
    let snap = wave_loop(1.0);
    let (mut t, diags) = timer_with(&snap, HEAD, &model("waveform")).unwrap();
    // The inverter drives the 1.5 fF of a flop input.
    let v = at(&mut t, "u_inv1/Y");
    let s = t.slew(v, SC).unwrap()[El::Late.idx()];
    close2(s, [4.0 * 1.5 * 0.6; 2]);
    let notes = t.notes().unwrap().to_vec();
    let no_wave: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "TIM0430")
        .collect();
    assert_eq!(no_wave.len(), 1, "{notes:?}");
    assert_eq!(
        no_wave[0].message,
        "2 nets have a driver arc with no waveform for the edge and were timed with the \
         effective capacitance model; first: n_a, n_d"
    );
    assert!(notes.iter().all(|d| d.code().as_str() != "TIM0431"));
    assert!(diags.iter().all(|d| d.severity() != Severity::Error));
    // The same design with `ceff` has the table slew at the inverter and none of the notes.
    let (mut c, diags) = timer_with(&snap, HEAD, &model("ceff")).unwrap();
    let v = at(&mut c, "u_inv1/Y");
    let s = c.slew(v, SC).unwrap()[El::Late.idx()];
    assert!(s[0] != 4.0 * 1.5 * 0.6, "{s:?}");
    assert!(
        c.notes()
            .unwrap()
            .iter()
            .chain(&diags)
            .all(|d| !["TIM0430", "TIM0431", "TIM0432", "TIM0433"].contains(&d.code().as_str()))
    );
}

/// A load below the first point of the load axis is not extrapolated: the driver is timed with
/// `ceff` and counted (`TIM0431`).
#[test]
fn a_load_off_the_waveform_axis_is_counted_and_timed_with_ceff() {
    let snap = wave_loop(2.0);
    let (mut t, _) = timer_with(&snap, HEAD, &model("waveform")).unwrap();
    let notes = t.notes().unwrap().to_vec();
    let off: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "TIM0431")
        .collect();
    assert_eq!(off.len(), 1, "{notes:?}");
    assert_eq!(
        off[0].message,
        "2 nets have an input slew or an effective capacitance outside the axes of the driver \
         waveform and were timed with the effective capacitance model; first: n_c, n_b"
    );
    // The fallback is the table: the slew is that of `ceff` at the load of the flop input.
    let v = at(&mut t, "u_inv1/Y");
    let s = t.slew(v, SC).unwrap()[El::Late.idx()];
    assert!(s[0] != 4.0 * 1.5 * 0.6, "{s:?}");
}

/// The source notes of the arcs with no CCS waveform are given by the build when the waveform
/// model is selected, and by no other model.
#[test]
fn the_build_gives_the_source_notes_in_the_waveform_model_only() {
    let libs = libs_edit(|l| {
        let inv = l.masters.iter_mut().find(|m| m.name == "INV").unwrap();
        for a in &mut inv.arcs {
            let t = std::sync::Arc::make_mut(&mut a.tables);
            t.rise_wave_why = Some(sc_db::library::WaveAbsent::NoCcs);
            t.fall_wave_why = Some(sc_db::library::WaveAbsent::NoCcs);
        }
    });
    let snap = design_db_in(
        libs,
        &[
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            ("u_inv2", "INV", &[("A", "n_c"), ("Y", "n_d")]),
        ],
        &[("clk", PortDir::Input, "n_a")],
    )
    .snapshot();
    let (_, diags) = timer_with(&snap, HEAD, &model("waveform")).unwrap();
    let n: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "TIM0425")
        .collect();
    assert_eq!(n.len(), 1, "{diags:?}");
    assert!(
        n[0].message.starts_with(
            "2 arcs and output edges have no CCS current waveform in the library (first: INV: A -> Y"
        ),
        "{}",
        n[0].message
    );
    let (_, diags) = timer_with(&snap, HEAD, &model("ceff")).unwrap();
    assert!(diags.iter().all(|d| d.code().as_str() != "TIM0425"));
}

/// The waveform model reads the tables of correlate mode; with another delay mode the drivers
/// are timed as with `ceff` and the build says so.
#[test]
fn the_waveform_model_with_estimate_mode_says_it_is_not_used() {
    let snap = wave_loop(1.0);
    let k = TimingKnobs {
        delay_calc: "estimate".to_owned(),
        ..model("waveform")
    };
    let (_, diags) = timer_with(&snap, HEAD, &k).unwrap();
    let n: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "TIM0433")
        .collect();
    assert_eq!(n.len(), 1, "{diags:?}");
    assert_eq!(
        n[0].message,
        "timing.net_model = waveform needs timing.delay_calc = correlate, not estimate: the \
         drivers are timed with the effective capacitance model"
    );
}
