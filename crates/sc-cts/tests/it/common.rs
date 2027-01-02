//! A delay model in the range of a 130 nm library and helpers.

use craft_core::geom::Point;
use craft_kernel::Job;
use sc_cts::{
    BuildLimits, Built, CellModel, GreedyDme, Linear, Sink, TreeBuilder, TreeInput, WireRc,
};

/// The wire of a mid metal layer: 0.166 Ohm and 0.215 fF per um, at 1000 DBU per um.
pub const WIRE: WireRc = WireRc {
    r: 1.66e-7,
    c: 2.15e-4,
};

fn cell(name: &str, in_cap: f64, d0: f64, r: f64, max_cap: f64, area: f64) -> CellModel {
    CellModel {
        name: name.to_owned(),
        in_cap_ff: in_cap,
        in_pin: None,
        d0_ps: d0,
        r_kohm: r,
        s0_ps: 20.0,
        rs_kohm: 2.0 * r,
        max_cap_ff: max_cap,
        area_um2: area,
        width_dbu: 0,
    }
}

/// Three buffers, weakest first.
pub fn model(wire: WireRc) -> Linear {
    Linear {
        wire,
        cells: vec![
            cell("b4", 2.0, 60.0, 4.0, 120.0, 8.0),
            cell("b8", 4.0, 70.0, 2.0, 240.0, 12.0),
            cell("b16", 8.0, 80.0, 1.0, 480.0, 20.0),
        ],
        slew_k: 4.0_f64.ln(),
    }
}

/// The clock buffers of a 130 nm library as `cts.build` characterises them (input capacitance,
/// delay and slew lines in the load at their own slew, capacitance limit), weakest first.
pub fn model_130() -> Linear {
    let c = |name: &str, i: f64, d0: f64, r: f64, s0: f64, rs: f64, m: f64| CellModel {
        name: name.to_owned(),
        in_cap_ff: i,
        in_pin: None,
        d0_ps: d0,
        r_kohm: r,
        s0_ps: s0,
        rs_kohm: rs,
        max_cap_ff: m,
        area_um2: 1.0,
        width_dbu: 0,
    };
    Linear {
        wire: WIRE,
        cells: vec![
            c("b4", 2.228, 172.48, 2.006, 13.68, 2.883, 517.0),
            c("b8", 4.157, 167.27, 1.152, 15.62, 1.645, 909.0),
            c("b16", 7.894, 173.82, 0.678, 19.24, 0.971, 1531.0),
        ],
        slew_k: 4.0_f64.ln(),
    }
}

/// Limits for the tests: slew 300 ps, clusters of at most 16 sinks within 40 um.
pub fn limits() -> BuildLimits {
    BuildLimits {
        max_slew_ps: 300.0,
        share: 0.9,
        skew_bound_ps: 0.0,
        cluster_size: 16,
        cluster_diameter_dbu: 40_000,
        max_detour_dbu: 100_000,
    }
}

pub fn sink(x: i32, y: i32, cap: f64) -> Sink {
    Sink {
        at: Point { x, y },
        cap_ff: cap,
        pin: None,
        offset_ps: 0.0,
        direct: false,
    }
}

pub fn build(root: Point, sinks: &[Sink], m: &Linear, lim: &BuildLimits) -> Built {
    GreedyDme
        .build(
            &TreeInput {
                root,
                sinks,
                gate_root: false,
            },
            m,
            lim,
            &Job::new(None),
        )
        .unwrap()
}

/// `n` sinks at pseudo-random places in a square of `side` DBU (`SplitMix64` from `seed`), caps
/// from 1 to 3 fF.
pub fn random_sinks(n: usize, side: i32, seed: u64) -> Vec<Sink> {
    let mut s = seed;
    let mut next = || {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    (0..n)
        .map(|_| {
            let x = (next() % side as u64) as i32;
            let y = (next() % side as u64) as i32;
            let c = 1.0 + (next() % 1000) as f64 / 500.0;
            sink(x, y, c)
        })
        .collect()
}
