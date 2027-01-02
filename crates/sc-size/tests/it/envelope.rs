//! The fits on the sky130 hd library: the minorant is below the table of every size at the nodes
//! and between them, both models are convex in the logarithms and do not fall in the slew or the
//! load, and the diagnostics of a table the model cannot read.
#![allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::manual_midpoint,
    clippy::assert_is_empty,
    reason = "test code"
)]

use craft_db::library::{ArcKind, Master, TimingArc};
use sc_size::fit::{Grid, axis_points};
use sc_size::{Group, Member, Model};

use crate::common::{by_names, groups, masters, members, sky130};

pub fn default_max() -> Option<f64> {
    sky130().libs[0].library.design_rules.max_transition_ps
}

/// The arcs of a master the group models, in master order (the rule of `Group::build`).
fn sized(m: &Master) -> Vec<&TimingArc> {
    m.arcs
        .iter()
        .filter(|a| {
            (a.tables.cell_rise.is_some() || a.tables.cell_fall.is_some())
                && matches!(
                    a.kind,
                    ArcKind::Combinational | ArcKind::RisingEdge | ArcKind::FallingEdge
                )
        })
        .collect()
}

/// The largest `(model - table) / table` over every table of every size of the group, on the
/// nodes and `sub - 1` points inside each cell, and how many points were looked at. The loads
/// are those up to which the output slew of the size is within the limit of its input pin.
pub fn worst_excess(g: &Group, ms: &[(u32, &Master)], model: Model, sub: usize) -> (f64, usize) {
    let mut worst = f64::NEG_INFINITY;
    let mut points = 0;
    for (j, a) in g.arcs.iter().enumerate() {
        for (e, edge) in a.edge.iter().enumerate() {
            let Some(edge) = edge else { continue };
            for (i, (_, m)) in ms.iter().enumerate() {
                let arc = sized(m)[j];
                let t = &arc.tables;
                let (d, s) = if e == 0 {
                    (&t.cell_rise, &t.rise_transition)
                } else {
                    (&t.cell_fall, &t.fall_transition)
                };
                let limit = m.pins[usize::from(arc.from)]
                    .max_transition_ps
                    .or(default_max())
                    .unwrap();
                let c_hi = Grid::of(s.as_ref().unwrap())
                    .unwrap()
                    .load_limit(edge.s_lo, limit);
                for (table, is_delay) in [(d, true), (s, false)] {
                    let grid = Grid::of(table.as_ref().unwrap()).unwrap();
                    let ss = if grid.has_s {
                        axis_points(&grid.s, sub, edge.s_lo, edge.s_hi)
                    } else {
                        vec![1.0]
                    };
                    let cs = if grid.has_c {
                        axis_points(&grid.c, sub, 0.0, c_hi)
                    } else {
                        vec![1.0]
                    };
                    for &sv in &ss {
                        for &cv in &cs {
                            let tv = grid.at(sv, cv);
                            let mv = if is_delay {
                                edge.delay_ps(model, sv, cv, g.x[i])
                            } else {
                                edge.slew_ps(model, sv, cv, g.x[i])
                            };
                            worst = worst.max((mv - tv) / tv.abs().max(1e-3));
                            points += 1;
                        }
                    }
                }
            }
        }
    }
    (worst, points)
}

#[test]
fn the_minorant_is_below_every_table_of_every_group_of_the_library() {
    let mut built = 0;
    let mut refused = 0;
    let mut points = 0;
    for ids in groups() {
        let ms = masters(&ids);
        let g = match Group::build(&members(&ms), default_max()) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("refused: {e:?}");
                refused += 1;
                continue;
            }
        };
        built += 1;
        // The nodes and five steps inside each cell are points of the final check (fifteen
        // steps); seven steps are not, and the minorant may be above the table there by a
        // tenth of a percent at most (a concave piece between sample points).
        for (sub, limit) in [(1, 1e-9), (5, 1e-9), (7, 1e-3)] {
            let (w, n) = worst_excess(&g, &ms, Model::Env, sub);
            points += n;
            assert!(
                w <= limit,
                "{}: minorant above its table by {w} (relative) at sub {sub}",
                ms[0].1.name
            );
        }
        // Pin capacitance and area stay below every size.
        for (i, (_, m)) in ms.iter().enumerate() {
            for (k, p) in m.pins.iter().enumerate() {
                assert!(g.pin_cap[Model::Env.idx()][k] * g.x[i] <= p.cap_ff + 1e-9);
            }
            assert!(g.area_per_x[0] * g.x[i] <= g.area_um2[i] + 1e-9);
        }
    }
    assert!(built > 100, "built {built}, refused {refused}");
    assert!(points > 100_000, "{points}");
    assert!(
        refused <= 1,
        "only the decap without an input pin has no model: {refused}"
    );
}

#[test]
fn a_bound_that_is_not_below_the_table_is_seen() {
    // Mutation: the least squares estimate used as the bound, and the minorant raised by 2 %.
    let ms = by_names(&["nand2_1", "nand2_2", "nand2_4"]);
    let g = Group::build(&members(&ms), default_max()).unwrap();
    let (w_env, _) = worst_excess(&g, &ms, Model::Env, 3);
    assert!(w_env <= 1e-9, "{w_env}");
    let (w_ls, _) = worst_excess(&g, &ms, Model::Ls, 3);
    assert!(
        w_ls > 1e-3,
        "the estimate is above its table somewhere: {w_ls}"
    );
    let mut raised = g.clone();
    for a in &mut raised.arcs {
        for e in a.edge.iter_mut().flatten() {
            for w in &mut e.delay[Model::Env.idx()].w {
                w[0] += 0.02;
            }
        }
    }
    let (w_raised, _) = worst_excess(&raised, &ms, Model::Env, 3);
    assert!(w_raised > 0.0, "{w_raised}");
}

#[test]
fn both_models_are_convex_in_the_logarithms_and_do_not_fall_in_slew_or_load() {
    let mut checked = 0;
    for ids in groups().into_iter().take(40) {
        let ms = masters(&ids);
        let Ok(g) = Group::build(&members(&ms), default_max()) else {
            continue;
        };
        for a in &g.arcs {
            for e in a.edge.iter().flatten() {
                for pieces in e.delay.iter().chain(&e.slew) {
                    assert!(!pieces.w.is_empty());
                    for w in &pieces.w {
                        assert!(w[1] >= 0.0 && w[2] >= 0.0, "{w:?}");
                    }
                    // Convexity of ln(v + o): the value at the midpoint of two points is at most
                    // the mean of the values at them.
                    let at = |u: f64, v: f64, y: f64| pieces.ln_plus(u, v, y);
                    let ys = g.x_max.ln();
                    for k in 0..40 {
                        let f = |j: f64| (0.3 * j).sin() * 3.0 + 3.0;
                        let k = f64::from(k);
                        let (p, q) = (
                            [f(k), f(k + 0.7) - 3.0, ys * 0.5 * (1.0 + f(k + 1.1).sin())],
                            [
                                f(k + 2.3),
                                f(k + 3.1) - 3.0,
                                ys * 0.5 * (1.0 + f(k + 4.2).cos()),
                            ],
                        );
                        let mid = at(
                            0.5 * (p[0] + q[0]),
                            0.5 * (p[1] + q[1]),
                            0.5 * (p[2] + q[2]),
                        );
                        let mean = 0.5 * (at(p[0], p[1], p[2]) + at(q[0], q[1], q[2]));
                        assert!(mid <= mean + 1e-9, "{mid} > {mean}");
                        checked += 1;
                    }
                }
            }
        }
    }
    assert!(checked > 1000, "{checked}");
}

#[test]
fn the_coordinate_follows_the_reference_pin_capacitance_not_the_area() {
    let ms = by_names(&["inv_1", "inv_2", "inv_4"]);
    let mut owned: Vec<_> = ms.iter().map(|&(i, m)| (i, m.clone())).collect();
    // Give the largest inverter the smallest area: the coordinate must not follow it.
    owned[2].1.area_um2 = Some(0.5);
    let mem: Vec<_> = owned
        .iter()
        .map(|(id, m)| Member { id: *id, master: m })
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
fn a_larger_size_is_faster_under_a_large_load_in_both_models() {
    let ms = by_names(&["buf_1", "buf_2", "buf_4"]);
    let g = Group::build(&members(&ms), default_max()).unwrap();
    let a = g
        .arcs
        .iter()
        .find(|a| a.kind == ArcKind::Combinational)
        .unwrap();
    let e = a.edge[0].as_ref().unwrap();
    for m in Model::ALL {
        let small = e.delay_ps(m, 40.0, 30.0, g.x[0]);
        let big = e.delay_ps(m, 40.0, 30.0, g.x[2]);
        assert!(big < small, "{} {big} {small}", m.name());
    }
}

fn owned_pair(a: &str, b: &str) -> Vec<(u32, Master)> {
    by_names(&[a, b])
        .iter()
        .map(|&(i, m)| (i, m.clone()))
        .collect()
}

fn build_owned(
    owned: &[(u32, Master)],
    dm: Option<f64>,
) -> Result<Group, craft_api::diag::Diagnostic> {
    let mem: Vec<_> = owned
        .iter()
        .map(|(id, m)| Member { id: *id, master: m })
        .collect();
    Group::build(&mem, dm)
}

#[test]
fn a_pin_with_no_transition_limit_has_its_code() {
    let mut owned = owned_pair("inv_1", "inv_2");
    for (_, m) in &mut owned {
        for p in &mut m.pins {
            p.max_transition_ps = None;
        }
    }
    let e = build_owned(&owned, None).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::NO_TRANSITION_LIMIT, "{e:?}");
    // With the library default the same group has a model.
    assert!(build_owned(&owned, Some(1500.0)).is_ok());
}

#[test]
fn a_table_the_model_cannot_read_has_its_code() {
    // A load axis that starts at 0 (the logarithm is not defined).
    let mut owned = owned_pair("inv_1", "inv_2");
    for a in &mut owned[1].1.arcs {
        let mut t = (*a.tables).clone();
        if let Some(r) = t.cell_rise.as_mut() {
            r.index_2[0] = 0.0;
        }
        a.tables = std::sync::Arc::new(t);
    }
    let e = build_owned(&owned, default_max()).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::TABLE_UNUSABLE, "{e:?}");
    // A value that is not finite.
    let mut owned = owned_pair("inv_1", "inv_2");
    for a in &mut owned[0].1.arcs {
        let mut t = (*a.tables).clone();
        if let Some(r) = t.rise_transition.as_mut() {
            r.values[0] = f64::NAN;
        }
        a.tables = std::sync::Arc::new(t);
    }
    let e = build_owned(&owned, default_max()).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::TABLE_UNUSABLE, "{e:?}");
}

#[test]
fn an_arc_with_a_delay_table_and_no_transition_table_has_its_code() {
    let mut owned = owned_pair("inv_1", "inv_2");
    for a in &mut owned[1].1.arcs {
        let mut t = (*a.tables).clone();
        t.fall_transition = None;
        a.tables = std::sync::Arc::new(t);
    }
    let e = build_owned(&owned, default_max()).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::NO_REFERENCE, "{e:?}");
}
