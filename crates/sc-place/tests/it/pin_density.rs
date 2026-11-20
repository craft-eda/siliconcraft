//! The pin density area adjustment: the rule of the sizes, and what the density model and the
//! fillers take from it.

#![allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "tests; whole-unit sizes compared exactly"
)]

use crate::common::{design, model, synthetic};
use sc_place::PlaceModel;
use sc_place::gp::density::Density;
use sc_place::gp::filler::plan;
use sc_place::gp::pin_density::sizes;
use sc_place::knobs::GlobalKnobs;

/// The cells of `synthetic(60)`, every length times 8 (whole-unit sizes grow in steps), with a
/// signal pin count by index: 2, 4 or 12.
fn with_pins() -> PlaceModel {
    let mut m = model(&design(&synthetic(60, 5))).0;
    let f = 8;
    for v in m.objs.w.iter_mut().chain(m.objs.h.iter_mut()) {
        *v *= f;
    }
    for p in &mut m.objs.at {
        p.x *= f;
        p.y *= f;
    }
    for s in m.rows.segments.iter_mut().chain(m.rows.rows.iter_mut()) {
        s.y *= f;
        s.x_lo *= f;
        s.x_hi *= f;
        s.site_w *= f;
    }
    m.rows.height *= f;
    m.rows.site_w *= f;
    m.region.lo.x *= f;
    m.region.lo.y *= f;
    m.region.hi.x *= f;
    m.region.hi.y *= f;
    for i in 0..m.objs.len() {
        m.objs.signal_pins[i] = match i % 3 {
            0 => 2,
            1 => 4,
            _ => 12,
        };
    }
    m
}

fn on() -> GlobalKnobs {
    GlobalKnobs {
        pin_density: true,
        target_density: 0.9,
        ..GlobalKnobs::default()
    }
}

/// The rule written out: mean density, scale, clamp, whole units about the centre.
fn expected(m: &PlaceModel, k: &GlobalKnobs) -> Vec<(f64, f64)> {
    let movable: Vec<usize> = (0..m.objs.len()).filter(|&i| m.objs.movable[i]).collect();
    let pins: f64 = movable
        .iter()
        .map(|&i| f64::from(m.objs.signal_pins[i]))
        .sum();
    let area: f64 = movable
        .iter()
        .map(|&i| f64::from(m.objs.w[i]) * f64::from(m.objs.h[i]))
        .sum();
    let d = pins / area;
    (0..m.objs.len())
        .map(|i| {
            let (w, h) = (f64::from(m.objs.w[i]), f64::from(m.objs.h[i]));
            let p = m.objs.signal_pins[i];
            if !m.objs.movable[i] || p <= 2 {
                return (w, h);
            }
            let s = ((f64::from(p) / d) / (w * h))
                .sqrt()
                .clamp(k.pin_scale_min, k.pin_scale_max);
            let even = |v: f64| 2.0 * ((v * s).floor() / 2.0).floor();
            (even(w), even(h))
        })
        .collect()
}

#[test]
fn off_is_the_true_size() {
    let m = with_pins();
    let k = GlobalKnobs {
        pin_density: false,
        ..on()
    };
    let got = sizes(&m, &k);
    for i in 0..m.objs.len() {
        assert_eq!(
            got[i],
            (f64::from(m.objs.w[i]), f64::from(m.objs.h[i])),
            "{i}"
        );
    }
}

#[test]
fn the_rule_of_the_sizes() {
    let m = with_pins();
    let k = on();
    let got = sizes(&m, &k);
    assert_eq!(got, expected(&m, &k));
    // The cells of 12 pins grew to the cap, the cells of 2 pins stayed, the others moved.
    let grown = |i: usize| got[i].0 * got[i].1 > f64::from(m.objs.w[i]) * f64::from(m.objs.h[i]);
    let movable: Vec<usize> = (0..m.objs.len()).filter(|&i| m.objs.movable[i]).collect();
    assert!(
        movable
            .iter()
            .any(|&i| m.objs.signal_pins[i] == 12 && grown(i))
    );
    assert!(
        movable
            .iter()
            .filter(|&&i| m.objs.signal_pins[i] == 2)
            .all(|&i| !grown(i))
    );
    // A fixed object keeps its true size.
    for i in (0..m.objs.len()).filter(|&i| !m.objs.movable[i]) {
        assert_eq!(got[i], (f64::from(m.objs.w[i]), f64::from(m.objs.h[i])));
    }
}

#[test]
fn the_cap_bounds_the_scale() {
    let m = with_pins();
    let k = GlobalKnobs {
        pin_scale_max: 1.0,
        pin_scale_min: 1.0,
        ..on()
    };
    let got = sizes(&m, &k);
    // Scale 1 keeps every size (the even rounding only trims an odd one by one unit).
    for i in (0..m.objs.len()).filter(|&i| m.objs.movable[i]) {
        assert!(got[i].0 <= f64::from(m.objs.w[i]) && got[i].0 >= f64::from(m.objs.w[i]) - 1.0);
        assert_eq!(got[i].1, f64::from(m.objs.h[i]));
    }
}

#[test]
fn fillers_and_density_take_the_grown_area() {
    let m = with_pins();
    let off = GlobalKnobs {
        pin_density: false,
        ..on()
    };
    let (p_off, p_on) = (plan(&m, &off).unwrap(), plan(&m, &on()).unwrap());
    assert!(p_on.movable_area > p_off.movable_area);
    assert!(p_on.count < p_off.count, "{} {}", p_on.count, p_off.count);
    let d = Density::new(&m, &p_on, &on()).unwrap();
    let want = sizes(&m, &on());
    for i in (0..m.objs.len()).filter(|&i| m.objs.movable[i]) {
        assert_eq!(d.size(i), want[i], "{i}");
        assert_eq!(d.base_size(i), want[i], "{i}");
    }
}

#[test]
fn inflation_is_relative_to_the_grown_size() {
    let m = with_pins();
    let k = on();
    let p = plan(&m, &k).unwrap();
    let mut d = Density::new(&m, &p, &k).unwrap();
    let before: Vec<(f64, f64)> = (0..m.objs.len()).map(|i| d.size(i)).collect();
    // A ratio of 1 adds nothing and keeps the grown size, not the true one.
    let added = d.inflate(&m, &vec![1.0; m.objs.len()]);
    assert_eq!(added, 0.0);
    for i in (0..m.objs.len()).filter(|&i| m.objs.movable[i]) {
        assert_eq!(d.size(i), before[i], "{i}");
    }
    // A ratio of 4 doubles the sides of the grown size.
    let i = (0..m.objs.len())
        .find(|&i| m.objs.movable[i] && m.objs.signal_pins[i] == 12)
        .unwrap();
    let mut r = vec![1.0; m.objs.len()];
    r[i] = 4.0;
    let added = d.inflate(&m, &r);
    assert_eq!(d.size(i), (before[i].0 * 2.0, before[i].1 * 2.0));
    assert!((added - before[i].0 * before[i].1 * 3.0).abs() < 1e-6);
}

#[test]
fn over_capacity_leaves_the_sizes_true_with_a_note() {
    use sc_place::codes::{PIN_DENSITY_ADJUST, PIN_DENSITY_SKIPPED};
    use sc_place::gp::pin_density::{adjust, note};
    let m = with_pins();
    let ws: f64 = m
        .rows
        .segments
        .iter()
        .map(|s| f64::from(s.x_hi - s.x_lo) * f64::from(m.rows.height))
        .sum();
    let fits = adjust(&m, &on());
    assert!(fits.skipped.is_none() && fits.cells > 0 && fits.added > 0.0);
    assert_eq!(note(&fits).code(), PIN_DENSITY_ADJUST);
    // A target between the true and the grown area: the grown area does not fit.
    let t = (fits.movable + fits.added / 2.0) / ws;
    let k = GlobalKnobs {
        target_density: t,
        ..on()
    };
    let a = adjust(&m, &k);
    assert!(a.skipped.is_some());
    assert_eq!(a.cells, 0);
    let off = GlobalKnobs {
        pin_density: false,
        ..k
    };
    assert_eq!(a.sizes, sizes(&m, &off));
    assert_eq!(note(&a).code(), PIN_DENSITY_SKIPPED);
}
