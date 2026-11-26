//! The envelope property on the sky130 hd library: at every size of every group, `env` delay,
//! output slew, pin capacitance and area are at most those of the size's own fitted line.
#![allow(clippy::unwrap_used, clippy::cast_precision_loss, reason = "test code")]

use sc_db::library::ArcKind;
use sc_size::{Group, Model};

use crate::common::{by_names, groups, masters, members, sky130};

const EPS: f64 = 1e-9;

fn default_max() -> Option<f64> {
    sky130().libs[0].library.design_rules.max_transition_ps
}

#[test]
fn env_is_below_every_size_of_every_group_of_the_library() {
    let mut built = 0;
    let mut refused = 0;
    let mut points = 0;
    for ids in groups() {
        let ms = masters(&ids);
        let Ok(g) = Group::build(&members(&ms), default_max()) else {
            refused += 1;
            continue;
        };
        built += 1;
        for (i, (_, m)) in ms.iter().enumerate() {
            let x = g.x[i];
            // Pin capacitance and area.
            for (k, p) in m.pins.iter().enumerate() {
                assert!(
                    g.pin_cap[Model::Env.idx()][k] * x <= p.cap_ff + EPS,
                    "{} pin {}",
                    m.name,
                    p.name
                );
            }
            assert!(g.area_per_x[0] * x <= g.area_um2[i] + EPS, "{}", m.name);
            // Delay and slew of each arc and edge.
            for a in &g.arcs {
                let arc = m
                    .arcs
                    .iter()
                    .find(|r| {
                        r.from == a.from && r.to == a.to && r.kind == a.kind && r.sense == a.sense
                    })
                    .unwrap();
                let fd = arc.fit.as_ref().unwrap();
                let cin = m.gain_cap_ff(a.from);
                for (e, edge) in a.edge.iter().enumerate() {
                    let Some(edge) = edge else { continue };
                    let (fit, sfit) = if e == 0 {
                        (fd.rise.as_ref().unwrap(), fd.rise_slew.as_ref().unwrap())
                    } else {
                        (fd.fall.as_ref().unwrap(), fd.fall_slew.as_ref().unwrap())
                    };
                    for j in 0..=20 {
                        // Also below and above the domain: the model clamps, each size clips its own.
                        let (lo, hi) = (0.5 * edge.s_lo, 2.0 * edge.s_hi);
                        let s = lo + (hi - lo) * f64::from(j) / 20.0;
                        for c in [0.5, 2.0, 8.0, 30.0] {
                            let h = c / cin;
                            let own = fit.delay_ps(h, s);
                            let env = edge.delay_ps(Model::Env, s, c, x);
                            assert!(
                                env <= own + 1e-6,
                                "{} arc {}->{} edge {e}: env {env} > own {own} at s={s} c={c}",
                                m.name,
                                a.from,
                                a.to
                            );
                            let own_s = sfit.slew_ps(h, fit.clip_slew(s));
                            let env_s = edge.slew_ps(Model::Env, s, c, x);
                            assert!(
                                env_s <= own_s + 1e-6,
                                "{} arc {}->{} edge {e}: env slew {env_s} > own {own_s}",
                                m.name,
                                a.from,
                                a.to
                            );
                            points += 1;
                        }
                    }
                }
            }
        }
    }
    // The envelope is checked on most of the library, not on a handful of groups.
    assert!(built > 100, "built {built}, refused {refused}");
    assert!(points > 10_000, "{points}");
}

#[test]
fn the_coordinate_follows_the_reference_pin_capacitance_not_the_area() {
    let ms = by_names(&["inv_1", "inv_2", "inv_4"]);
    let mut owned: Vec<_> = ms.iter().map(|&(i, m)| (i, m.clone())).collect();
    // Give the largest inverter the smallest area: the coordinate must not follow it.
    owned[2].1.area_um2 = Some(0.5);
    let mem: Vec<_> = owned
        .iter()
        .map(|(id, m)| sc_size::Member { id: *id, master: m })
        .collect();
    let g = Group::build(&mem, default_max()).unwrap();
    let rp = usize::from(g.ref_pin.unwrap());
    let c: Vec<f64> = owned.iter().map(|(_, m)| m.pins[rp].cap_ff).collect();
    assert!((g.x[0] - 1.0).abs() < 1e-12, "{:?}", g.x);
    for i in 0..3 {
        assert!((g.x[i] - c[i] / c[0]).abs() < 1e-12, "{:?} {c:?}", g.x);
    }
    assert!(g.x_max > 3.0, "{}", g.x_max);
}

#[test]
fn the_load_coefficient_is_the_least_over_the_sizes_of_the_scaled_slope() {
    let ms = by_names(&["buf_1", "buf_2", "buf_4"]);
    let g = Group::build(&members(&ms), default_max()).unwrap();
    for a in g.arcs.iter().filter(|a| a.kind == ArcKind::Combinational) {
        for (e, edge) in a.edge.iter().enumerate() {
            let Some(edge) = edge else { continue };
            let mut least = f64::INFINITY;
            for (i, (_, m)) in ms.iter().enumerate() {
                let arc = m
                    .arcs
                    .iter()
                    .find(|r| r.from == a.from && r.to == a.to && r.kind == a.kind)
                    .unwrap();
                let fd = arc.fit.as_ref().unwrap();
                let fit = if e == 0 { &fd.rise } else { &fd.fall };
                let b = fit.as_ref().unwrap().b_ps;
                least = least.min(b * g.x[i] / m.gain_cap_ff(a.from));
            }
            assert!((edge.delay[Model::Env.idx()].r - least).abs() < 1e-12);
            // The least-squares coefficient is not the envelope.
            assert!(edge.delay[Model::Ls.idx()].r >= edge.delay[Model::Env.idx()].r - 1e-12);
        }
    }
}

#[test]
fn a_negative_load_slope_has_its_code_and_no_bound() {
    use sc_db::library::FittedDelay;
    let ms = by_names(&["inv_1", "inv_2"]);
    let mut owned: Vec<_> = ms.iter().map(|&(i, m)| (i, m.clone())).collect();
    for a in &mut owned[1].1.arcs {
        if let Some(f) = a.fit.as_mut() {
            let mut fd: FittedDelay = (**f).clone();
            if let Some(r) = fd.rise.as_mut() {
                r.b_ps = -1.0;
            }
            *f = std::sync::Arc::new(fd);
        }
    }
    let mem: Vec<_> = owned
        .iter()
        .map(|(id, m)| sc_size::Member { id: *id, master: m })
        .collect();
    let e = Group::build(&mem, default_max()).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::NEGATIVE_LOAD_SLOPE, "{e:?}");
}

#[test]
fn a_negative_output_slew_slope_has_its_code_and_no_bound() {
    use sc_db::library::FittedDelay;
    let ms = by_names(&["inv_1", "inv_2"]);
    let mut owned: Vec<_> = ms.iter().map(|&(i, m)| (i, m.clone())).collect();
    for a in &mut owned[0].1.arcs {
        if let Some(f) = a.fit.as_mut() {
            let mut fd: FittedDelay = (**f).clone();
            if let Some(s) = fd.fall_slew.as_mut() {
                s.g_ps = -1.0;
            }
            *f = std::sync::Arc::new(fd);
        }
    }
    let mem: Vec<_> = owned
        .iter()
        .map(|(id, m)| sc_size::Member { id: *id, master: m })
        .collect();
    let e = Group::build(&mem, default_max()).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::NEGATIVE_SLEW_LOAD_SLOPE, "{e:?}");
}

#[test]
fn a_pin_with_no_transition_limit_has_its_code() {
    let ms = by_names(&["inv_1", "inv_2"]);
    let mut owned: Vec<_> = ms.iter().map(|&(i, m)| (i, m.clone())).collect();
    for (_, m) in &mut owned {
        for p in &mut m.pins {
            p.max_transition_ps = None;
        }
    }
    let mem: Vec<_> = owned
        .iter()
        .map(|(id, m)| sc_size::Member { id: *id, master: m })
        .collect();
    let e = Group::build(&mem, None).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::NO_TRANSITION_LIMIT, "{e:?}");
    // With the library default the same group has a bound.
    assert!(Group::build(&mem, Some(1500.0)).is_ok());
}

#[test]
fn a_delay_that_falls_in_the_slew_has_its_code_and_no_bound() {
    use sc_db::library::FittedDelay;
    let ms = by_names(&["inv_1", "inv_2"]);
    let mut owned: Vec<_> = ms.iter().map(|&(i, m)| (i, m.clone())).collect();
    for a in &mut owned[1].1.arcs {
        if let Some(f) = a.fit.as_mut() {
            let mut fd: FittedDelay = (**f).clone();
            if let Some(r) = fd.rise.as_mut() {
                r.c = -1.0;
                r.e_ps = 0.0;
                r.log_term = false;
            }
            *f = std::sync::Arc::new(fd);
        }
    }
    let mem: Vec<_> = owned
        .iter()
        .map(|(id, m)| sc_size::Member { id: *id, master: m })
        .collect();
    let e = Group::build(&mem, default_max()).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::SLEW_PART_FALLS, "{e:?}");
}
