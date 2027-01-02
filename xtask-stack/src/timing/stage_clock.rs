//! The clock-tree column of the stage bench (`--clock-tree`): the stage model of the clock tree
//! builder against the timer on the clock nets of a built tree.
//!
//! The checkpoint holds a design after `cts.build` (placed, legal). The timer of the corpus flow
//! times it with propagated clocks on the Steiner wires of the kit RC. Every net whose driver
//! has a clock time is a stage of the tree: a buffer or a clock gate driving it from its clock
//! input, or a clock port with no driving cell. Each stage is timed as `cts.build` times it,
//! with the stage calculation of the timer on the clock wire (`Timer::stage_calc`,
//! `StageCalc::arc_stage_detail` from the clock input pin per edge, `ideal_stage_detail` at a
//! port), on the committed places of its pins:
//!
//! - per stage, in isolation: from the timer's slews at the driver input, each term against
//!   the timer (the driver delay and slew, the wire delay and slew at each sink, the path from
//!   the driver input to its latest sink);
//! - per register, chained: from the root down, each stage from the slews the model gave the
//!   stage above, the latency of every register clock pin (the timer's latency at the root
//!   input plus the stages on the way) against the timer's latency, per edge.
//!
//! The first is the stage rule itself; the second is what the builder's figures make of it over
//! a whole tree. The placement of the clock cells is not part of either: both read the committed
//! places.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use craft_core::geom::Point;
use craft_core::id::PinId;
use craft_core::names::NameLookup as _;
use craft_db::Db;
use craft_db::library::{ArcKind, Sense};
use craft_kernel::Job;
use sc_timing::stage::{StageDetail, StageWire};
use sc_timing::{El, Scenario, TimingKnobs, VertexId, WireKnobs};
use serde::Serialize;

use super::stage_bench::{Stat, Terms, pairs, stat};

/// The kind of driver of a stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) enum Kind {
    /// A cell with no sequential behaviour (a buffer or inverter of the tree).
    Buffer,
    /// A clock gate.
    Gate,
    /// A clock port with no driving cell.
    Port,
}

/// One stage: the model in isolation and the timer.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct StageRow {
    /// The vertex of the driver pin.
    pub driver: u32,
    pub kind: Kind,
    pub model: Terms,
    pub timer: Terms,
    /// The model again, with the places of the pins from the design (the origin of each cell,
    /// its orientation and the pin shapes of its master: how `cts.build` and `cts.refine` place
    /// them) in place of the timer's own description of the net.
    pub design: Terms,
    /// As `design`, with every cell taken as placed in orientation N.
    pub north: Terms,
}

/// One register clock pin: the chained model latency and the timer's, per edge.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct SinkRow {
    /// The vertex of the pin.
    pub pin: u32,
    pub model: [f64; 2],
    pub timer: [f64; 2],
}

/// The clock-tree column of one checkpoint.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ClockColumn {
    pub name: String,
    pub stages: Vec<StageRow>,
    pub sinks: Vec<SinkRow>,
    /// Clock nets left out: a port with a driving cell, or a driver with no single unate arc
    /// from a clock input (a register output of a generated clock).
    pub left_out: usize,
}

/// The terms of the stage column.
pub(crate) const STAGE_TERMS: [&str; 5] = ["delay", "slew", "wire", "sink_slew", "path"];

impl ClockColumn {
    /// The summary: per term of the stages, `path` per kind of driver, and the latency of the
    /// registers.
    pub(crate) fn summary(&self) -> BTreeMap<String, Stat> {
        let mut out = BTreeMap::new();
        for term in STAGE_TERMS {
            let all: Vec<(f64, f64)> = self
                .stages
                .iter()
                .flat_map(|s| pairs(term, &s.model, &s.timer))
                .collect();
            out.insert(format!("stage.{term}"), stat(&all));
            for (tag, pick) in [
                (
                    "design",
                    (|s: &StageRow| s.design.clone()) as fn(&StageRow) -> Terms,
                ),
                ("north", |s: &StageRow| s.north.clone()),
            ] {
                let all: Vec<(f64, f64)> = self
                    .stages
                    .iter()
                    .flat_map(|s| pairs(term, &pick(s), &s.timer))
                    .collect();
                out.insert(format!("stage.{term}.{tag}"), stat(&all));
            }
        }
        for kind in [Kind::Buffer, Kind::Gate, Kind::Port] {
            let all: Vec<(f64, f64)> = self
                .stages
                .iter()
                .filter(|s| s.kind == kind)
                .flat_map(|s| pairs("path", &s.model, &s.timer))
                .collect();
            if !all.is_empty() {
                out.insert(format!("stage.path.{kind:?}").to_lowercase(), stat(&all));
            }
        }
        let lat: Vec<(f64, f64)> = self
            .sinks
            .iter()
            .flat_map(|s| [(s.model[0], s.timer[0]), (s.model[1], s.timer[1])])
            .collect();
        out.insert("register.latency".to_owned(), stat(&lat));
        out
    }
}

/// The terms of detail `d` with input slews `in_slew`.
fn terms_of(d: &StageDetail, in_slew: [f64; 2]) -> Terms {
    let wire: Vec<[f64; 2]> = (0..d.sink[0].len())
        .map(|k| [d.sink[0][k].delay_ps, d.sink[1][k].delay_ps])
        .collect();
    let sink_slew = (0..d.sink[0].len())
        .map(|k| [d.sink[0][k].slew_ps, d.sink[1][k].slew_ps])
        .collect();
    Terms {
        in_slew,
        delay: d.delay_ps,
        slew: d.out_slew_ps,
        path: path(d.delay_ps, &wire),
        wire,
        sink_slew,
    }
}

/// The largest driver delay plus wire delay over the sinks and edges.
fn path(delay: [f64; 2], wire: &[[f64; 2]]) -> f64 {
    wire.iter()
        .flat_map(|w| [delay[0] + w[0], delay[1] + w[1]])
        .filter(|x| x.is_finite())
        .fold(f64::NAN, f64::max)
}

/// A clock net: its driver, and for a cell (the cell, its output pin, whether it is sequential)
/// its unate combinational arcs into the output (input pin, its vertex, inverting).
struct Cand {
    net: u32,
    driver: VertexId,
    port: bool,
    cell: Option<(craft_core::id::LibCellId, u16, bool)>,
    arcs: Vec<(u16, VertexId, bool)>,
}

/// A stage of the tree as found in the timer.
struct Found {
    net: u32,
    driver: VertexId,
    kind: Kind,
    /// The driver cell, its clock input and output pin (indices of the pins of the master), and
    /// whether the arc inverts; `None` for a port.
    arc: Option<(craft_core::id::LibCellId, u16, u16, bool)>,
    /// The vertex of the clock input (the port itself for a port).
    input: VertexId,
}

/// The database of a checkpoint file, loaded from a copy under `scratch`.
fn open_db(path: &Path, scratch: &Path) -> Result<Db> {
    let reader = craft_db::checkpoint::Reader::open_copy(path, scratch)
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    Db::from_checkpoint(&reader, &sc_app::sections::section_registry())
        .map_err(|e| anyhow::anyhow!("{e:?}"))
}

/// Measures the clock-tree column of the checkpoint `path` with the wire RC `wire`; the
/// checkpoint is read from a copy under `scratch`.
///
/// # Errors
/// A checkpoint that does not load, a timer that cannot be built or updated.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "the stages, then the chain, in one walk; the timer, the design and the knobs in short names"
)]
pub(crate) fn measure(
    name: &str,
    file: &Path,
    scratch: &Path,
    wire: &crate::pulp::kit_wire::WireRc,
) -> Result<ClockColumn> {
    let db = open_db(file, scratch)?;
    let snap = db.snapshot();
    let d = &snap.design;
    let libs = d.libs.clone().context("the checkpoint has no library")?;
    let k = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "steiner".to_owned(),
        clocks: "propagated".to_owned(),
        ..TimingKnobs::default()
    };
    let w = WireKnobs {
        signal_r_kohm_per_um: wire.signal.resistance_kohm_per_um,
        signal_c_ff_per_um: wire.signal.capacitance_ff_per_um,
        signal_detour_by_sinks: vec![crate::pulp::kit_wire::STEINER_LENGTH.to_owned()],
        clock_r_kohm_per_um: wire.clock.resistance_kohm_per_um,
        clock_c_ff_per_um: wire.clock.capacitance_ff_per_um,
        ..WireKnobs::default()
    };
    let job = Job::new(None);
    let e = |d: craft_api::diag::Diagnostic| anyhow::anyhow!("{:?}: {}", d.code(), d.message);
    let (mut t, _para) = super::bench::timer_of(&db, &k, &w, &job).map_err(e)?;
    t.update(&job).map_err(e)?;
    let sc = Scenario(0);
    let late = El::Late.idx();

    // The nets whose driver has a clock time.
    let drivers: Vec<(u32, VertexId)> = (0..t.net_count())
        .filter_map(|n| t.net_driver(n).map(|v| (n, v)))
        .collect();
    let verts: Vec<VertexId> = drivers.iter().map(|x| x.1).collect();
    let at_drivers = t.clock_pin_times(sc, &verts, &job).map_err(e)?;
    // Per clock net: the driver, and for a cell its unate combinational arcs into the output.
    let mut cands: Vec<Cand> = Vec::new();
    let mut left_out = 0usize;
    for (&(net, driver), times) in drivers.iter().zip(&at_drivers) {
        if times.is_none() {
            continue;
        }
        if let Some(port) = t.net_driver_port(net) {
            if t.port_driving_cell(port).is_some() {
                left_out += 1;
                continue;
            }
            cands.push(Cand {
                net,
                driver,
                port: true,
                cell: None,
                arcs: Vec::new(),
            });
            continue;
        }
        let Some(pin) = t.vertex_pin(driver) else {
            left_out += 1;
            continue;
        };
        let inst = *d.pins.inst.get(pin.raw());
        let craft_db::MasterRef::LibCell(cell) = d.insts.master.get(inst.raw()).to_owned() else {
            left_out += 1;
            continue;
        };
        let m = libs.master(cell);
        let pin_name = d.name(*d.pins.port.get(pin.raw()));
        let Some(out) = m.pins.iter().position(|p| p.name == pin_name) else {
            left_out += 1;
            continue;
        };
        let pins_of: Vec<(String, PinId)> = d
            .pins_of(inst)
            .into_iter()
            .map(|p| (d.name(*d.pins.port.get(p.raw())).to_owned(), p))
            .collect();
        let mut arcs = Vec::new();
        for a in &m.arcs {
            if usize::from(a.to) != out || a.kind != ArcKind::Combinational || a.sense == Sense::Non
            {
                continue;
            }
            let from_name = &m.pins[usize::from(a.from)].name;
            let Some(&(_, p)) = pins_of.iter().find(|(n, _)| n == from_name) else {
                continue;
            };
            let Some(v) = t.pin_vertex(p) else { continue };
            arcs.push((a.from, v, a.sense == Sense::Negative));
        }
        cands.push(Cand {
            net,
            driver,
            port: false,
            cell: Some((cell, u16::try_from(out)?, m.seq.is_some())),
            arcs,
        });
    }
    // The clock input of a cell: the one input of its arcs that has a clock time.
    let ins: Vec<VertexId> = cands
        .iter()
        .flat_map(|c| c.arcs.iter().map(|a| a.1))
        .collect();
    let ins_times = t.clock_pin_times(sc, &ins, &job).map_err(e)?;
    let mut next = ins_times.iter();
    let mut found = Vec::new();
    for c in &cands {
        let clocked: Vec<(u16, VertexId, bool)> = c
            .arcs
            .iter()
            .filter(|_| next.next().is_some_and(Option::is_some))
            .copied()
            .collect();
        match (c.port, c.cell, clocked.as_slice()) {
            (true, ..) => found.push(Found {
                net: c.net,
                driver: c.driver,
                kind: Kind::Port,
                arc: None,
                input: c.driver,
            }),
            (false, Some((cell, out, seq)), [(from, input, inv)]) => found.push(Found {
                net: c.net,
                driver: c.driver,
                kind: if seq { Kind::Gate } else { Kind::Buffer },
                arc: Some((cell, *from, out, *inv)),
                input: *input,
            }),
            _ => left_out += 1,
        }
    }

    // The stages as the timer has them: driver place, sinks, and the clock times of the pins.
    let placement = craft_db::DesignPlacement::of(db.id(), &snap);
    let stages: Vec<sc_timing::stage::NetStage> = {
        let guard = t.drc_ready(sc).map_err(e)?;
        found
            .iter()
            .map(|f| guard.net_stage(f.net, &placement).context("no stage"))
            .collect::<Result<_>>()?
    };
    let mut want: Vec<VertexId> = Vec::new();
    for (f, st) in found.iter().zip(&stages) {
        want.push(f.input);
        want.push(f.driver);
        want.extend(st.sink_vertex.iter().map(|&v| VertexId(v)));
    }
    want.sort_unstable_by_key(|v| v.0);
    want.dedup();
    let got = t.clock_pin_times(sc, &want, &job).map_err(e)?;
    let times: BTreeMap<u32, sc_timing::skew::PinClockTimes> = want
        .iter()
        .zip(got)
        .filter_map(|(v, x)| x.map(|x| (v.0, x)))
        .collect();
    let lat = |v: u32| times.get(&v).map_or([f64::NAN; 2], |x| x.latency[late]);
    let slew = |v: u32| times.get(&v).map_or([f64::NAN; 2], |x| x.slew[late]);

    let pin_of: BTreeMap<u32, PinId> = want
        .iter()
        .filter_map(|v| t.vertex_pin(*v).map(|p| (v.0, p)))
        .collect();
    let guard = t.drc_ready(sc).map_err(e)?;
    let calc = guard.stage_calc(sc, StageWire::Clock).map_err(e)?;
    let model_with = |f: &Found, at: Point, sinks: &[sc_buffer::StageSink], in_slew: [f64; 2]| {
        match f.arc {
            Some((cell, from, to, _)) => calc.arc_stage_detail(cell, from, to, at, sinks, in_slew),
            None => calc.ideal_stage_detail(at, sinks, in_slew),
        }
        .map_err(e)
    };
    let model_at = |f: &Found, st: &sc_timing::stage::NetStage, in_slew: [f64; 2]| {
        model_with(f, st.at.unwrap_or(Point { x: 0, y: 0 }), &st.sinks, in_slew)
    };
    // The place of the pin of vertex `v` from the design: the origin of its instance, its
    // orientation (or N) and the pin shapes of its master; `None` for a port.
    let place_of = |v: u32, north: bool| -> Option<Point> {
        let pin = *pin_of.get(&v)?;
        let inst = *d.pins.inst.get(pin.raw());
        let craft_db::MasterRef::LibCell(cell) = d.insts.master.get(inst.raw()).to_owned() else {
            return None;
        };
        let m = libs.master(cell);
        let pin_name = d.name(*d.pins.port.get(pin.raw()));
        let ix = m.pins.iter().position(|p| p.name == pin_name)?;
        let origin = Point {
            x: *d.insts.x.get(inst.raw()),
            y: *d.insts.y.get(inst.raw()),
        };
        let o = if north {
            craft_core::geom::Orient::N
        } else {
            *d.insts.orient.get(inst.raw())
        };
        sc_timing::stage::pin_at(m, ix, origin, o)
    };
    let src = |f: &Found, rf: usize| match f.arc {
        Some((.., true)) => 1 - rf,
        _ => rf,
    };

    // Per stage in isolation.
    let mut rows = Vec::with_capacity(found.len());
    for (f, st) in found.iter().zip(&stages) {
        let in_slew = slew(f.input.0);
        let model = terms_of(&model_at(f, st, in_slew)?, in_slew);
        let (li, lo) = (lat(f.input.0), lat(f.driver.0));
        let delay = [lo[0] - li[src(f, 0)], lo[1] - li[src(f, 1)]];
        let wire: Vec<[f64; 2]> = st
            .sink_vertex
            .iter()
            .map(|&v| {
                let l = lat(v);
                [l[0] - lo[0], l[1] - lo[1]]
            })
            .collect();
        let timer = Terms {
            in_slew,
            delay,
            slew: slew(f.driver.0),
            path: path(delay, &wire),
            wire,
            sink_slew: st.sink_vertex.iter().map(|&v| slew(v)).collect(),
        };
        let described = |north: bool| -> Result<Terms> {
            let at = place_of(f.driver.0, north)
                .or(st.at)
                .unwrap_or(Point { x: 0, y: 0 });
            let sinks: Vec<sc_buffer::StageSink> = st
                .sinks
                .iter()
                .zip(&st.sink_vertex)
                .map(|(x, &v)| sc_buffer::StageSink {
                    at: place_of(v, north).unwrap_or(x.at),
                    ..*x
                })
                .collect();
            Ok(terms_of(&model_with(f, at, &sinks, in_slew)?, in_slew))
        };
        let (design, north) = (described(false)?, described(true)?);
        rows.push(StageRow {
            driver: f.driver.0,
            kind: f.kind,
            model,
            timer,
            design,
            north,
        });
    }

    // Chained, from the roots down: the model's own slews and arrivals.
    let by_input: BTreeMap<u32, usize> = found
        .iter()
        .enumerate()
        .map(|(i, f)| (f.input.0, i))
        .collect();
    let mut is_child = vec![false; found.len()];
    for st in &stages {
        for v in &st.sink_vertex {
            if let Some(&c) = by_input.get(v) {
                is_child[c] = true;
            }
        }
    }
    let mut arr_in: Vec<Option<([f64; 2], [f64; 2])>> = vec![None; found.len()];
    let mut queue: Vec<usize> = Vec::new();
    for (i, f) in found.iter().enumerate() {
        if !is_child[i] {
            arr_in[i] = Some((lat(f.input.0), slew(f.input.0)));
            queue.push(i);
        }
    }
    let mut sinks = Vec::new();
    let mut seen = vec![false; found.len()];
    while let Some(i) = queue.pop() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let (f, st) = (&found[i], &stages[i]);
        let Some((a_in, s_in)) = arr_in[i] else {
            continue;
        };
        let dt = model_at(f, st, s_in)?;
        let out = [
            a_in[src(f, 0)] + dt.delay_ps[0],
            a_in[src(f, 1)] + dt.delay_ps[1],
        ];
        for (k, &v) in st.sink_vertex.iter().enumerate() {
            let a = [
                out[0] + dt.sink[0][k].delay_ps,
                out[1] + dt.sink[1][k].delay_ps,
            ];
            let s = [dt.sink[0][k].slew_ps, dt.sink[1][k].slew_ps];
            if let Some(&c) = by_input.get(&v) {
                if arr_in[c].is_none() {
                    arr_in[c] = Some((a, s));
                    queue.push(c);
                }
            } else if times.get(&v).is_some_and(|x| x.active.iter().any(|&b| b)) {
                sinks.push(SinkRow {
                    pin: v,
                    model: a,
                    timer: lat(v),
                });
            }
        }
    }
    sinks.sort_by_key(|s| s.pin);
    Ok(ClockColumn {
        name: name.to_owned(),
        stages: rows,
        sinks,
        left_out,
    })
}

/// Prints the column of `c`.
pub(crate) fn print(c: &ClockColumn) {
    println!(
        "clock tree `{}`: {} stages ({} buffers, {} gates, {} ports), {} registers, {} clock nets left out",
        c.name,
        c.stages.len(),
        c.stages.iter().filter(|s| s.kind == Kind::Buffer).count(),
        c.stages.iter().filter(|s| s.kind == Kind::Gate).count(),
        c.stages.iter().filter(|s| s.kind == Kind::Port).count(),
        c.sinks.len(),
        c.left_out
    );
    println!(
        "  clock_tree_vs_timer (the stage model of cts.build against the timer), |error| in ps:"
    );
    for (k, s) in c.summary() {
        println!(
            "    {k:<20} n {:>6}  median {:>8.3}  p95 {:>8.3}  worst {:>9.3}",
            s.n, s.median_abs_ps, s.p95_abs_ps, s.worst_abs_ps
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{ClockColumn, Kind, SinkRow, StageRow, Terms, path};

    fn terms(delay: [f64; 2], wire: Vec<[f64; 2]>) -> Terms {
        Terms {
            in_slew: [50.0, 60.0],
            delay,
            slew: [30.0, 40.0],
            path: path(delay, &wire),
            sink_slew: vec![[31.0, 41.0]; wire.len()],
            wire,
        }
    }

    /// The path is the largest driver delay plus wire delay over the sinks and edges.
    #[test]
    fn the_path_is_the_latest_sink_over_both_edges() {
        assert_eq!(path([10.0, 20.0], &[[1.0, 2.0], [5.0, 1.0]]), 22.0);
        assert_eq!(path([10.0, f64::NAN], &[[1.0, 2.0], [5.0, 1.0]]), 15.0);
    }

    /// The summary pairs the model with the timer per term, per kind of driver and per register
    /// edge: a delay off by 3 ps on one edge of a gate shows in the delay and in the path of
    /// gates, not of buffers, and a register off by 7 ps in the latency.
    #[test]
    fn the_summary_pairs_each_term_with_the_timer() {
        let same = terms([100.0, 90.0], vec![[2.0, 3.0]]);
        let c = ClockColumn {
            name: "t".to_owned(),
            stages: vec![
                StageRow {
                    driver: 1,
                    kind: Kind::Buffer,
                    model: same.clone(),
                    timer: same.clone(),
                    design: same.clone(),
                    north: same.clone(),
                },
                StageRow {
                    driver: 2,
                    kind: Kind::Gate,
                    model: terms([103.0, 90.0], vec![[2.0, 3.0]]),
                    design: terms([100.0, 90.0], vec![[2.0, 3.0]]),
                    north: terms([111.0, 90.0], vec![[2.0, 3.0]]),
                    timer: same,
                },
            ],
            sinks: vec![SinkRow {
                pin: 3,
                model: [507.0, 500.0],
                timer: [500.0, 500.0],
            }],
            left_out: 0,
        };
        let s = c.summary();
        assert_eq!(s["stage.delay"].n, 4);
        assert_eq!(s["stage.delay"].worst_abs_ps, 3.0);
        assert_eq!(s["stage.path.gate"].worst_abs_ps, 3.0);
        assert_eq!(s["stage.path.buffer"].worst_abs_ps, 0.0);
        assert!(!s.contains_key("stage.path.port"));
        assert_eq!(s["stage.wire"].worst_abs_ps, 0.0);
        // The model on the design's own description is not the timer's description: a
        // description that differs shows, and one that agrees reads 0.
        assert_eq!(s["stage.delay.design"].worst_abs_ps, 0.0);
        assert_eq!(s["stage.delay.north"].worst_abs_ps, 11.0);
        assert_eq!(s["register.latency"].n, 2);
        assert_eq!(s["register.latency"].worst_abs_ps, 7.0);
    }
}
