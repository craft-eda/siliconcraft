//! The measurement behind `timing.ceff_iterations` (see the design page "Delay calculation").
//!
//! Needs `SC_SKY130_HD` (`nix develop`). Run with
//! `nix develop -c cargo nextest run -p sc-timing --run-ignored only measure_ceff_iterations --no-capture`.
//!
//! No placed sky130 design is reachable from this crate, so the nets are random: the pins of
//! each net are drawn uniformly in a square whose side is log-uniform from 20 to 2000 um, the
//! Steiner tree is built by the timer's own builder, and the unit RC is the mean of the three
//! lowest sky130 routing layers (`wire.signal_layer_range` from li1 to met2). Drivers and
//! sinks are sky130 high-density buffers, inverters and gates; nets whose total capacitance is
//! above the maximum capacitance of the driver pin are skipped. The driver delay and slew come
//! from the delay tables (correlate mode). For each net, rising and falling output edge and
//! input slew, the result of 1 to 16 steps is compared with a solve of 100 steps, over the
//! solves of 100 steps that converged; the others are counted and reported separately.
#![allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    reason = "test code"
)]

use std::sync::Arc;

use craft_core::geom::Point;
use craft_db::library::PinDirection;
use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_steiner::{Lut, Tree, steiner};
use sc_timing::delay::{DelayMode, PackedLib, calc};
use sc_timing::wire::Fallback;
use sc_timing::wire::ceff::ceff;
use sc_timing::wire::elmore::{RcTree, pin_caps_ff};
use sc_timing::wire::pi::pi_model;
use sc_timing::wire::unit_rc::{UnitRc, routing_layers};
use sc_timing::{Rf, TimingKnobs};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn set() -> LibSet {
    let dir = craft_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let built = build(&inputs, "test").unwrap();
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// `wire.signal_layer_range` for the measurement: the three lowest routing layers (li1, met1,
/// met2), which carry the short nets of a placed design.
const WIRE_LAYERS: (&str, &str) = ("li1", "met2");

fn quantile(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * q) as usize]
}

#[test]
#[ignore = "measurement; needs SC_SKY130_HD (nix develop)"]
fn measure_ceff_iterations() {
    let set = set();
    let (lib, _) = PackedLib::build(&set).unwrap();
    let unit = UnitRc::from_layers(
        &routing_layers(set.layers(), Some(WIRE_LAYERS), "wire.signal_layer_range").unwrap(),
    )
    .unwrap();
    let dbu = f64::from(set.libs[0].library.dbu_per_micron);
    let lut = Lut::load().unwrap();
    let knobs = sc_timing::wire::steiner_knobs(&TimingKnobs::default());
    let correlate = calc(DelayMode::Correlate);

    let names = |prefix: &str, sizes: &[&str]| -> Vec<String> {
        sizes
            .iter()
            .map(|s| format!("sky130_fd_sc_hd__{prefix}_{s}"))
            .collect()
    };
    let drivers: Vec<_> = [
        names("buf", &["1", "2", "4", "8"]),
        names("inv", &["1", "2", "4", "8"]),
        names("nand2", &["1", "2", "4"]),
        names("nor2", &["1", "2"]),
    ]
    .concat()
    .into_iter()
    .filter_map(|n| set.cell(&n))
    .collect();
    let sinks: Vec<_> = [
        names("inv", &["1", "2"]),
        names("buf", &["1", "2"]),
        names("nand2", &["1"]),
        names("nor2", &["1"]),
    ]
    .concat()
    .into_iter()
    .filter_map(|n| set.cell(&n))
    .collect();
    assert!(!drivers.is_empty() && !sinks.is_empty());
    let input_pin = |id| {
        u16::try_from(
            set.master(id)
                .pins
                .iter()
                .position(|p| p.direction == PinDirection::Input)
                .unwrap(),
        )
        .unwrap()
    };

    let max_iters = 16usize;
    // errors[k] over all cases for k+1 Newton steps, in ps of driver delay and in fF of Ceff.
    let mut err_ps: Vec<Vec<f64>> = vec![Vec::new(); max_iters];
    let mut err_ff: Vec<Vec<f64>> = vec![Vec::new(); max_iters];
    let mut rng = Rng(20_261_027);
    let (mut cases, mut full_pi, mut pi_fallbacks) = (0usize, 0usize, 0usize);
    let (mut over_max_cap, mut ref_not_converged, mut ref_fallback) = (0usize, 0usize, 0usize);
    let mut n_not_converged = vec![0usize; max_iters];
    for _ in 0..4000 {
        let side = 20.0 * 100.0_f64.powf(rng.unit()) * dbu;
        let nsink = 1 + rng.below(12);
        let mut pins = Vec::new();
        for i in 0..=nsink {
            let p = Point {
                x: (rng.unit() * side) as i32,
                y: (rng.unit() * side) as i32,
            };
            pins.push((p, u32::try_from(i).unwrap()));
        }
        let tree: Tree = steiner(&pins, &knobs, lut);
        let drv = drivers[rng.below(drivers.len())];
        let arc = &lib.arcs_of(drv)[0];
        let out_pin = usize::from(arc.to_pin);
        let thr = lib.pins_of(drv)[out_pin].thresholds;
        let sink_cells: Vec<_> = (0..nsink)
            .map(|_| {
                let c = sinks[rng.below(sinks.len())];
                (c, input_pin(c))
            })
            .collect();
        let in_slew = 10.0 + 190.0 * rng.unit();
        for out in Rf::ALL {
            let caps = pin_caps_ff(
                &lib,
                std::iter::once(None).chain(sink_cells.iter().map(|&s| Some(s))),
                out,
            );
            let rc = RcTree::build(&tree, &unit, dbu, &caps);
            let (pi, fb) = pi_model(&rc);
            if fb.is_some() {
                pi_fallbacks += 1;
                continue;
            }
            // The net must be one the driver is allowed to drive.
            if set.master(drv).pins[out_pin]
                .max_cap_ff
                .is_some_and(|m| pi.total() > m)
            {
                over_max_cap += 1;
                continue;
            }
            let Some(solved) = ceff(&lib, arc, &thr, out, in_slew, pi, correlate, 100) else {
                continue;
            };
            cases += 1;
            if solved.case != sc_timing::wire::ceff::Case::Pi {
                // Not iterated: every count gives the same value.
                continue;
            }
            full_pi += 1;
            match solved.fallback {
                Some(Fallback::Ceff) => {
                    ref_fallback += 1;
                    continue;
                }
                Some(_) => {
                    ref_not_converged += 1;
                    eprintln!("reference not converged: {pi:?} {solved:?}");
                    continue;
                }
                None => {}
            }
            for k in 1..=max_iters {
                let o = ceff(&lib, arc, &thr, out, in_slew, pi, correlate, k as u32).unwrap();
                if o.fallback.is_some() {
                    n_not_converged[k - 1] += 1;
                }
                err_ps[k - 1].push((o.drv_delay - solved.drv_delay).abs());
                err_ff[k - 1].push((o.c_eff - solved.c_eff).abs());
            }
        }
    }
    eprintln!(
        "wire.signal_layer_range {WIRE_LAYERS:?}, unit RC {unit:?}\ncases {cases}, full pi {full_pi}, \
         skipped over max capacitance {over_max_cap}, pi fallbacks {pi_fallbacks}, \
         references with TIM0406 {ref_fallback}, references not converged {ref_not_converged}"
    );
    eprintln!("steps  median_ps    p99_ps      max_ps   max_fF  share_above_0.01ps  flagged");
    for k in 0..max_iters {
        let mut ps = err_ps[k].clone();
        let ff = &err_ff[k];
        eprintln!(
            "{:5}  {:9.2e}  {:9.2e}  {:9.2e}  {:9.2e}  {:8.5}  {:7}",
            k + 1,
            quantile(&mut ps, 0.5),
            quantile(&mut ps, 0.99),
            ps.iter().copied().fold(0.0, f64::max),
            ff.iter().copied().fold(0.0, f64::max),
            ps.iter().filter(|&&e| e > 0.01).count() as f64 / ps.len() as f64,
            n_not_converged[k]
        );
    }
}
