//! The buffered-net model on hand stage models: an Elmore line with linear cells, checked
//! against the closed forms and against chains computed by hand from the same model.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::too_many_lines,
    reason = "test code"
)]

use std::sync::atomic::{AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::buffered::{
    Bind, Branch, BufKnobs, BufNetEst, BufNetIn, BufOut, BufSink, BufWire, BufferedModel,
    Characterised, Depth, MAX_ROUNDS, MAX_SPACINGS, NET_WIDE, STEPS, SinkEst, SlewRule, Variant,
    gain_buffers, gain_levels,
};
use sc_buffer::choose::largest;
use sc_buffer::cluster::Cx;
use sc_buffer::{BufferCell, BuildKnobs, SinkWire, StageDetail, StageModel, StageSink};
use sc_steiner::{Lut, SteinerKnobs, Tree};

/// A linear cell: delay `d0 + r * load + beta * s_in`, output slew
/// `s0 + ks * r * load + gamma * s_in`; the fall edge scaled by `fall`.
#[derive(Clone, Copy)]
struct Lin {
    r: f64,
    d0: f64,
    beta: f64,
    ks: f64,
    s0: f64,
    gamma: f64,
}

const fn lin(r: f64, d0: f64) -> Lin {
    Lin {
        r,
        d0,
        beta: 0.0,
        ks: 1.0,
        s0: 0.0,
        gamma: 0.0,
    }
}

/// Cells on an Elmore line: `r` kOhm and `c` fF per database unit; a sink's slew is the
/// output slew plus `kw` times its Elmore delay. Counts its calls.
struct Elm {
    cells: Vec<Lin>,
    r: f64,
    c: f64,
    kw: f64,
    fall: f64,
    calls: AtomicU64,
}

fn dist(a: Point, b: Point) -> f64 {
    ((i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs()) as f64
}

impl Elm {
    fn new(cells: Vec<Lin>, r: f64, c: f64) -> Elm {
        Elm {
            cells,
            r,
            c,
            kw: 0.0,
            fall: 1.0,
            calls: AtomicU64::new(0),
        }
    }

    /// The Elmore delay to the sink at distance `x` among sinks at `(distance, cap)` on a line
    /// of length `span`.
    fn elmore(&self, sinks: &[(f64, f64)], span: f64, x: f64) -> f64 {
        let mut pts: Vec<f64> = sinks.iter().map(|s| s.0).filter(|&p| p <= x).collect();
        pts.push(0.0);
        pts.sort_by(f64::total_cmp);
        pts.dedup();
        let mut d = 0.0;
        for w in pts.windows(2) {
            let (y0, y1) = (w[0], w[1]);
            let cs: f64 = sinks.iter().filter(|s| s.0 > y0).map(|s| s.1).sum();
            let len = y1 - y0;
            d += self.r * (self.c * (span * len - (y1 * y1 - y0 * y0) / 2.0) + cs * len);
        }
        d
    }

    fn detail(&self, cell: LibCellId, at: Point, sinks: &[StageSink], s_in: f64) -> StageDetail {
        let p = self.cells[cell.raw() as usize];
        let line: Vec<(f64, f64)> = sinks.iter().map(|s| (dist(at, s.at), s.cap_ff)).collect();
        let span = line.iter().map(|s| s.0).fold(0.0, f64::max);
        // The wire load over the Steiner tree of the stage (on a line from the origin, the
        // span), so a characterised stage reproduces it off the line too.
        let mut pins = vec![(at, 0_u32)];
        pins.extend(sinks.iter().enumerate().map(|(i, s)| (s.at, i as u32 + 1)));
        let len = sc_steiner::steiner(&pins, &SteinerKnobs::new(12, 0.3), Lut::load().unwrap())
            .length() as f64;
        assert!(sinks.iter().any(|s| s.at.y != at.y || s.at.x < at.x) || len == span);
        let load: f64 = line.iter().map(|s| s.1).sum::<f64>() + self.c * len;
        let mut d = StageDetail {
            load_ff: [load; 2],
            delay_ps: [0.0; 2],
            out_slew_ps: [0.0; 2],
            sink: [Vec::new(), Vec::new()],
        };
        for e in 0..2 {
            let sc = if e == 1 { self.fall } else { 1.0 };
            d.delay_ps[e] = sc * (p.d0 + p.r * load + p.beta * s_in);
            d.out_slew_ps[e] = sc * (p.s0 + p.ks * p.r * load + p.gamma * s_in);
            d.sink[e] = line
                .iter()
                .map(|&(x, _)| {
                    let el = self.elmore(&line, span, x);
                    SinkWire {
                        delay_ps: el,
                        slew_ps: d.out_slew_ps[e] + self.kw * el,
                    }
                })
                .collect();
        }
        d
    }
}

impl StageModel for Elm {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.detail(cell, at, sinks, in_slew_ps))
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        Ok(self.detail(cell, at, sinks, 0.0))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (self.r, self.c)
    }
}

fn cell(id: u32, area: f64, cin: f64) -> BufferCell {
    BufferCell {
        cell: LibCellId::new(id),
        name: format!("B{id}"),
        area_um2: area,
        in_cap_ff: cin,
        in_fanout: 1.0,
        in_max_trans: f64::INFINITY,
        out_max_cap: f64::INFINITY,
        out_max_fanout: f64::INFINITY,
        out_max_trans: f64::INFINITY,
        in_off: Point { x: 0, y: 0 },
        out_off: Point { x: 0, y: 0 },
        width_sites: 0,
    }
}

fn knobs(variant: Variant) -> BufKnobs {
    BufKnobs {
        share: 1.0,
        gain: 4.0,
        dbu_per_um: 1000.0,
        variant,
        branch: Branch::Free,
        slew: SlewRule::Steady,
        depth: Depth::Ceil,
        steiner: SteinerKnobs::new(12, 0.3),
        curve_terms: 8192,
    }
}

fn build(m: &Elm, cells: &[BufferCell], k: &BufKnobs) -> Characterised {
    Characterised::build(&[m as &dyn StageModel], cells, k).unwrap()
}

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn sink(at: Point, cap: f64) -> BufSink {
    BufSink {
        at: Some(at),
        cap_ff: [cap; 2],
    }
}

/// The result of one net: the estimate and the sinks per edge.
struct Res {
    est: Option<BufNetEst>,
    sinks: [Vec<SinkEst>; 2],
    area_at: Vec<(u32, f64)>,
}

fn run(model: &Characterised, drive: u8, sinks: &[BufSink], wire: BufWire<'_>) -> Res {
    let n = sinks.len();
    let (mut r, mut f) = (vec![SinkEst::default(); n], vec![SinkEst::default(); n]);
    let mut area_at = Vec::new();
    let est = model.net(
        &BufNetIn {
            group: 0,
            drive,
            driver_at: Some(p(0, 0)),
            sinks,
            wire,
        },
        &mut BufOut {
            sink: [&mut r, &mut f],
            area_at: &mut area_at,
        },
    );
    Res {
        est,
        sinks: [r, f],
        area_at,
    }
}

/// A two-pin net of length `l` along x.
fn two_pin(l: i32) -> Tree {
    Tree {
        nodes: vec![p(0, 0), p(l, 0)],
        edges: vec![(0, 1)],
    }
}

/// The Alpert et al. assumptions: zero intrinsic delay, Elmore wire, driver and sinks equal to
/// the one buffer, slews that do not change delays.
fn alpert() -> (Elm, Vec<BufferCell>, f64, f64, f64, f64) {
    let (rb, cb, r, c) = (1.0, 2.0, 1e-4, 2e-4);
    let m = Elm::new(vec![lin(rb, 0.0)], r, c);
    (m, vec![cell(0, 1.0, cb)], rb, cb, r, c)
}

#[test]
fn spacing_and_tail_slope_equal_alpert_on_the_hand_model() {
    let (m, cells, rb, cb, r, c) = alpert();
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    assert_eq!(model.dropped(), []);
    let ch = model.chain(0, LibCellId::new(0)).unwrap();
    // Eq. 4: L_opt = sqrt(2 R_b C_b / (R C)).
    let l_opt = (2.0 * rb * cb / (r * c)).sqrt();
    assert_eq!(ch.bind, Bind::Delay);
    assert!(
        (ch.x_dbu as f64 - l_opt).abs() <= 1.0,
        "{} {l_opt}",
        ch.x_dbu
    );
    // Eq. 1 over L: R_b C + R C_b + sqrt(2 R_b C_b R C).
    let tau = rb * c + r * cb + (2.0 * rb * cb * r * c).sqrt();
    for e in 0..2 {
        assert!(
            (ch.tau_ps_per_dbu[e] - tau).abs() <= 1e-9 * tau,
            "{:?}",
            ch.tau_ps_per_dbu
        );
        // The steady slew by hand: ks * R_b * load at the spacing plus no wire term.
        let x = ch.x_dbu as f64;
        assert!((ch.slew_ps[e] - rb * (cb + c * x)).abs() < 1e-9);
    }
    // The delay is linear on the tail with that slope.
    let (l1, l2) = (30 * ch.x_dbu as i32, 40 * ch.x_dbu as i32);
    let t1 = two_pin(l1);
    let t2 = two_pin(l2);
    let s = [sink(p(l1, 0), cb)];
    let a = run(&model, 0, &s, BufWire::Tree(&t1));
    let s2 = [sink(p(l2, 0), cb)];
    let b = run(&model, 0, &s2, BufWire::Tree(&t2));
    let (da, db) = (
        f64::from(a.sinks[0][0].delay0_ps),
        f64::from(b.sinks[0][0].delay0_ps),
    );
    // No jump where the tail takes over from the table: half a step either side of its end.
    let step = model.step_dbu(0).unwrap();
    let lt = (model.rows(0, 0).unwrap() - 1) as f64 * step;
    let (inside, beyond) = (
        model.row(0, 0, lt - step / 2.0).unwrap(),
        model.row(0, 0, lt + step / 2.0).unwrap(),
    );
    for e in 0..2 {
        let d = beyond.delay0_ps[e] - inside.delay0_ps[e];
        assert!((d - tau * step).abs() <= tau * step, "{d} {}", tau * step);
    }
    let want = tau * f64::from(l2 - l1);
    assert!((db - da - want).abs() <= 1e-5 * db, "{da} {db} {want}");
}

/// A model whose slew feeds back: output slew `0.5 * s_in + R load`, sink slew plus the
/// Elmore delay, and a tight transition limit.
fn slewy(limit: f64) -> (Elm, Vec<BufferCell>) {
    let mut m = Elm::new(
        vec![Lin {
            gamma: 0.5,
            beta: 0.1,
            s0: 2.0,
            ..lin(1.0, 3.0)
        }],
        1e-4,
        2e-4,
    );
    m.kw = 1.0;
    let mut b = cell(0, 1.0, 2.0);
    b.in_max_trans = limit;
    (m, vec![b])
}

/// The sink slew of a stage at spacing `x` from input slew `s` on the model of [`slewy`].
fn sink_slew(m: &Elm, x: f64, s: f64) -> f64 {
    let d = m.detail(
        LibCellId::new(0),
        p(0, 0),
        &[StageSink {
            at: p(x as i32, 0),
            cap_ff: 2.0,
            pin: None,
        }],
        s,
    );
    d.sink[0][0].slew_ps
}

#[test]
fn the_slew_and_the_spacing_are_one_fixed_point_at_a_binding_slew_limit() {
    let free = {
        let (m, cells) = slewy(f64::INFINITY);
        build(&m, &cells, &knobs(Variant::ChainBranch))
            .chain(0, LibCellId::new(0))
            .unwrap()
            .clone()
    };
    assert_eq!(free.bind, Bind::Delay);
    let limit = 0.5 * free.slew_ps[0];
    let (m, cells) = slewy(limit);
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let ch = model.chain(0, LibCellId::new(0)).unwrap();
    assert_eq!(ch.bind, Bind::Slew);
    assert!(ch.x_dbu < free.x_dbu);
    let x = ch.x_dbu as f64;
    for e in 0..2 {
        let s = ch.slew_ps[e];
        // The steady slew at the chosen spacing: a stage gives it back.
        assert!((sink_slew(&m, x, s) - s).abs() < 1e-5, "{s}");
        // The spacing is the longest under the limit at that slew.
        assert!(sink_slew(&m, x, s) <= limit);
        assert!(sink_slew(&m, x + 1.0, s) > limit);
    }
}

#[test]
fn the_capacitance_and_the_slew_limit_bind() {
    let (m, mut cells, _, cb, _, c) = alpert();
    let base = build(&m, &cells, &knobs(Variant::ChainBranch))
        .chain(0, LibCellId::new(0))
        .unwrap()
        .x_dbu;
    // A capacitance limit of half the delay-optimal stage load.
    let lim = cb + c * base as f64 / 2.0;
    cells[0].out_max_cap = lim;
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let ch = model.chain(0, LibCellId::new(0)).unwrap();
    assert_eq!(ch.bind, Bind::Cap);
    assert_eq!(ch.x_dbu, ((lim - cb) / c).floor() as i64);
    // With a share, the limit shrinks with it.
    let mut k = knobs(Variant::ChainBranch);
    k.share = 0.5;
    cells[0].out_max_cap = 2.0 * lim;
    let ch = build(&m, &cells, &k)
        .chain(0, LibCellId::new(0))
        .unwrap()
        .clone();
    assert_eq!(ch.x_dbu, ((lim - cb) / c).floor() as i64);
    // A limit below the cell's own input: no spacing meets it, the cell is dropped.
    cells[0].out_max_cap = 0.5 * cb;
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    assert_eq!(model.chain(0, LibCellId::new(0)), None);
    assert_eq!(model.dropped().len(), 1);
    assert_eq!(model.dropped()[0].why, sc_buffer::buffered::DropWhy::Limit);
    assert_eq!(model.tail(0), None);
    // No wire and no limit: nothing bounds the spacing, so the cell is dropped, not timed at a
    // clamped length.
    let m0 = Elm::new(vec![lin(1.0, 5.0)], 0.0, 0.0);
    let model = build(&m0, &[cell(0, 1.0, 1.0)], &knobs(Variant::ChainBranch));
    assert_eq!(model.dropped().len(), 1);
    assert_eq!(
        model.dropped()[0].why,
        sc_buffer::buffered::DropWhy::Unbounded
    );
    // A capacitance limit bounds it again.
    let mut capped = cell(0, 1.0, 1.0);
    capped.out_max_cap = 2.0;
    let m1 = Elm::new(vec![lin(1.0, 5.0)], 0.0, 1e-4);
    let model = build(&m1, &[capped], &knobs(Variant::ChainBranch));
    assert_eq!(model.dropped(), []);
    let ch = model.chain(0, LibCellId::new(0)).unwrap();
    assert_eq!((ch.bind, ch.x_dbu), (Bind::Cap, 10_000));
    // A transition limit binds the same way.
    let (m, cells) = slewy(f64::INFINITY);
    let free = build(&m, &cells, &knobs(Variant::ChainBranch));
    let x = free.chain(0, LibCellId::new(0)).unwrap().x_dbu;
    assert_eq!(free.chain(0, LibCellId::new(0)).unwrap().bind, Bind::Delay);
    let s = free.chain(0, LibCellId::new(0)).unwrap().slew_ps[0];
    let (m, cells) = slewy(0.8 * s);
    let ch = build(&m, &cells, &knobs(Variant::ChainBranch))
        .chain(0, LibCellId::new(0))
        .unwrap()
        .clone();
    assert_eq!(ch.bind, Bind::Slew);
    assert!(ch.x_dbu < x);
}

#[test]
fn the_short_table_holds_k_0_and_short_nets_are_not_selected() {
    let (m, cells, _, cb, _, _) = alpert();
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let x = model.chain(0, LibCellId::new(0)).unwrap().x_dbu as f64;
    let short = model.row(0, 0, 0.5 * x).unwrap();
    assert_eq!(short.k, 0);
    assert_eq!(short.delay0_ps, short.k0_delay0_ps);
    let long = model.row(0, 0, 3.0 * x).unwrap();
    assert!(long.k >= 2, "{long:?}");
    let t = two_pin((0.5 * x) as i32);
    let r = run(
        &model,
        0,
        &[sink(p((0.5 * x) as i32, 0), cb)],
        BufWire::Tree(&t),
    );
    assert_eq!(r.est, None);
    // Continuity: wherever the table's best is `k = 0`, it is the unbuffered path itself.
    let step = model.step_dbu(0).unwrap();
    for i in 0..model.rows(0, 0).unwrap() {
        let row = model.row(0, 0, i as f64 * step).unwrap();
        if row.k == 0 {
            assert_eq!(row.delay0_ps, row.k0_delay0_ps, "row {i}");
            let l = (i as f64 * step) as i32;
            let t = two_pin(l);
            let r = run(&model, 0, &[sink(p(l, 0), cb)], BufWire::Tree(&t));
            assert_eq!(r.est, None, "row {i}");
        }
    }
}

/// The driver stage plus the hop of a chain computed by hand on `m`, per edge: the driver `d`
/// at input slew `s_in` drives the first segment `min(x0, l / (k + 1))` into repeater `b`,
/// the repeaters split the rest evenly, the last drives `sink_cap`.
#[allow(clippy::too_many_arguments, reason = "one chain")]
fn hand_chain(
    m: &Elm,
    cells: &[BufferCell],
    d: usize,
    b: usize,
    l: f64,
    k: u32,
    x0: f64,
    s_in: [f64; 2],
    sink_cap: f64,
) -> [f64; 2] {
    let st = |c: usize, len: f64, cap: f64, s: f64, e: usize| {
        let g = m.detail(
            cells[c].cell,
            p(0, 0),
            &[StageSink {
                at: p(len as i32, 0),
                cap_ff: cap,
                pin: None,
            }],
            s,
        );
        (g.delay_ps[e] + g.sink[e][0].delay_ps, g.sink[e][0].slew_ps)
    };
    [0, 1].map(|e| {
        if k == 0 {
            return st(d, l, sink_cap, s_in[e], e).0;
        }
        let kf = f64::from(k);
        let a = x0.min(l / (kf + 1.0)).round();
        let (mut tot, mut s) = st(d, a, cells[b].in_cap_ff, s_in[e], e);
        let mut prev = a;
        for j in 1..=k {
            let pj = if j == k {
                l
            } else {
                a + (f64::from(j) * (l - a) / kf).round()
            };
            let cap = if j == k { sink_cap } else { cells[b].in_cap_ff };
            let (dd, ss) = st(b, pj - prev, cap, s, e);
            tot += dd;
            s = ss;
            prev = pj;
        }
        tot
    })
}

#[test]
fn the_best_cell_of_a_length_has_the_least_delay() {
    // A: weak, small, no intrinsic delay; B: strong, large, with intrinsic delay.
    let m = Elm::new(vec![lin(4.0, 0.0), lin(0.5, 20.0)], 1e-4, 2e-4);
    let cells = vec![cell(0, 1.0, 1.0), cell(1, 4.0, 4.0)];
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let step = model.step_dbu(0).unwrap();
    let c_ref = model.c_ref(0).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for class in 0..2_u8 {
        let d = class as usize;
        let s_c = model
            .chain(0, LibCellId::new(u32::from(class)))
            .unwrap()
            .slew_ps;
        let x0 = model.first_segment(0, class).unwrap() as f64;
        for i in 1..model.rows(0, class).unwrap() {
            let l = (i as f64 * step).round();
            // The candidates of the table: k = 0 and, per cell, round(l / x) and its neighbours.
            let mut best: Option<(f64, f64, u32, u32)> = None;
            let mut consider = |b: usize, k: u32| {
                let t = hand_chain(&m, &cells, d, b, l, k, x0, s_c, c_ref);
                let key = (
                    t[0].max(t[1]),
                    f64::from(k) * cells[b].area_um2,
                    b as u32,
                    k,
                );
                let better = best.is_none_or(|bk| {
                    key.0
                        .total_cmp(&bk.0)
                        .then(key.1.total_cmp(&bk.1))
                        .then((key.2, key.3).cmp(&(bk.2, bk.3)))
                        .is_lt()
                });
                if better {
                    best = Some(key);
                }
            };
            consider(model.tail(0).unwrap().raw() as usize, 0);
            for b in 0..2 {
                let x = model.chain(0, LibCellId::new(b as u32)).unwrap().x_dbu as f64;
                let r = (l / x).round() as i64;
                for k in (r - 1).max(1)..=(r + 1).max(1) {
                    consider(b, k as u32);
                }
            }
            let (_, _, b, k) = best.unwrap();
            let row = model.row(0, class, l).unwrap();
            assert_eq!(row.k, k, "class {class} length {l}");
            if k > 0 {
                assert_eq!(row.cell.raw(), b, "class {class} length {l}");
                seen.insert(b);
            }
        }
    }
    // Both cells win somewhere: the best cell switches with the length or the driver.
    assert_eq!(seen.len(), 2, "{seen:?}");
}

/// A chain model with intrinsic delay and slew feedback, two cells.
fn real() -> (Elm, Vec<BufferCell>) {
    let mut m = Elm::new(
        vec![
            Lin {
                beta: 0.2,
                gamma: 0.3,
                s0: 4.0,
                ..lin(2.0, 8.0)
            },
            Lin {
                beta: 0.1,
                gamma: 0.2,
                s0: 3.0,
                ..lin(0.5, 12.0)
            },
        ],
        1e-4,
        2e-4,
    );
    m.kw = 0.5;
    m.fall = 1.2;
    (m, vec![cell(0, 1.0, 1.0), cell(1, 3.0, 3.0)])
}

#[test]
fn the_driver_stage_is_counted_once() {
    let (m, cells) = real();
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let t = model.tail(0).unwrap();
    let class = model.class_of(0, t).unwrap();
    let drv = &cells[t.raw() as usize];
    let step = model.step_dbu(0).unwrap();
    let l = (12.0 * step).round();
    let row = model.row(0, class, l).unwrap();
    assert!(row.k >= 2, "{row:?}");
    let c_ref = model.c_ref(0).unwrap();
    let tree = two_pin(l as i32);
    let r = run(
        &model,
        class,
        &[sink(p(l as i32, 0), c_ref)],
        BufWire::Tree(&tree),
    );
    let est = r.est.unwrap();
    let s_c = model.chain(0, t).unwrap().slew_ps;
    let rep = &cells[row.cell.raw() as usize];
    for e in 0..2 {
        // The driver arc at the model's driver load, at the class's input slew.
        let arc = m.detail(
            drv.cell,
            p(0, 0),
            &[StageSink {
                at: p(0, 0),
                cap_ff: est.driver_load_ff[e],
                pin: None,
            }],
            s_c[e],
        );
        let drv_slew = arc.out_slew_ps[e];
        let model_total = arc.delay_ps[e] + r.sinks[e][0].delay_ps(drv_slew);
        // The chain by hand: the driver drives the first segment, repeater j segment j + 1.
        let a = row.first_dbu.round();
        let k = f64::from(row.k);
        let mut pos = vec![a];
        for j in 1..=row.k {
            pos.push(if j == row.k {
                l
            } else {
                a + (f64::from(j) * (l - a) / k).round()
            });
        }
        let g0 = m.detail(
            drv.cell,
            p(0, 0),
            &[StageSink {
                at: p(a as i32, 0),
                cap_ff: rep.in_cap_ff,
                pin: None,
            }],
            s_c[e],
        );
        let mut hand = g0.delay_ps[e] + g0.sink[e][0].delay_ps;
        let mut s = g0.sink[e][0].slew_ps;
        for j in 1..pos.len() {
            let cap = if j == pos.len() - 1 {
                c_ref
            } else {
                rep.in_cap_ff
            };
            let g = m.detail(
                rep.cell,
                p(0, 0),
                &[StageSink {
                    at: p((pos[j] - pos[j - 1]) as i32, 0),
                    cap_ff: cap,
                    pin: None,
                }],
                s,
            );
            hand += g.delay_ps[e] + g.sink[e][0].delay_ps;
            s = g.sink[e][0].slew_ps;
        }
        assert!(
            (model_total - hand).abs() < 1e-3 * hand,
            "edge {e}: {model_total} {hand}"
        );
        // The slew at the sink is the chain's.
        assert!((f64::from(r.sinks[e][0].slew_ps) - s).abs() < 1e-3 * s);
    }
}

#[test]
fn the_last_stage_drives_the_sink_load() {
    let (m, cells) = real();
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let t = model.tail(0).unwrap();
    let class = model.class_of(0, t).unwrap();
    let c_ref = model.c_ref(0).unwrap();
    let l = (8.0 * model.step_dbu(0).unwrap()).round() as i32;
    let tree = two_pin(l);
    let one = run(&model, class, &[sink(p(l, 0), c_ref)], BufWire::Tree(&tree));
    let two = run(
        &model,
        class,
        &[sink(p(l, 0), 2.0 * c_ref)],
        BufWire::Tree(&tree),
    );
    let row = model.row(0, class, f64::from(l)).unwrap();
    assert!(row.k >= 1);
    let slope = model.chain(0, row.cell).unwrap().last_ps_per_ff;
    for e in 0..2 {
        let d = f64::from(two.sinks[e][0].delay0_ps) - f64::from(one.sinks[e][0].delay0_ps);
        assert!(
            (d - c_ref * slope[e]).abs() < 1e-3,
            "{d} {}",
            c_ref * slope[e]
        );
        assert!(slope[e] > 0.0);
    }
}

#[test]
fn a_weak_driver_gets_a_shorter_first_segment_and_its_own_selection() {
    let (m, cells) = real();
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let weak = model.class_of(0, LibCellId::new(0)).unwrap();
    let strong = model.class_of(0, LibCellId::new(1)).unwrap();
    assert!(model.first_segment(0, weak).unwrap() < model.first_segment(0, strong).unwrap());
    // The real driver's class from its delay slope.
    let s = model
        .drive_class_of(&m, 0, LibCellId::new(0), 1, p(0, 0))
        .unwrap();
    assert_eq!(s, Some(weak));
    // The selection uses the real class: a weak driver takes the model at a shorter length.
    let x = model.chain(0, model.tail(0).unwrap()).unwrap().x_dbu;
    let first = |class: u8| {
        (1..200)
            .map(|i| i * x / 20)
            .find(|&l| {
                let t = two_pin(l as i32);
                run(
                    &model,
                    class,
                    &[sink(p(l as i32, 0), 1.0)],
                    BufWire::Tree(&t),
                )
                .est
                .is_some()
            })
            .unwrap()
    };
    assert!(
        first(weak) < first(strong),
        "{} {}",
        first(weak),
        first(strong)
    );
}

#[test]
fn per_um_is_the_tail_slope_and_the_table_slope() {
    let (m, cells, ..) = alpert();
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let ch = model.chain(0, LibCellId::new(0)).unwrap();
    let um = 1000.0;
    let rows = model.rows(0, 0).unwrap();
    let step = model.step_dbu(0).unwrap();
    let tail = model.row(0, 0, (rows as f64 + 3.5) * step).unwrap();
    for e in 0..2 {
        assert!((tail.per_um[e] - ch.tau_ps_per_dbu[e] * um).abs() < 1e-9);
    }
    // Below the tail: the slope between the two rows around the length (no slew terms here,
    // so the hop is the intercept).
    let (a, b) = (
        model.row(0, 0, 3.0 * step).unwrap(),
        model.row(0, 0, 4.0 * step).unwrap(),
    );
    let mid = model.row(0, 0, 3.4 * step).unwrap();
    for e in 0..2 {
        let fd = (b.delay0_ps[e] - a.delay0_ps[e]) / step * um;
        assert!((mid.per_um[e] - fd).abs() < 1e-9, "{} {fd}", mid.per_um[e]);
    }
}

/// A net with a trunk to a Steiner point `s` at `(ls, 0)`, then sink 1 at `(l, 0)` and the
/// side sinks `sides` hanging off `s` at `(ls, 500 * (j + 1))`; and a second branch at the
/// driver to a Steiner point `q` at `(0, -1000)` with two sinks. Node order: driver, sink 1,
/// the side sinks, the two sinks behind `q`, then `s` and `q`.
fn branchy(l: i32, ls: i32, sides: usize) -> (Tree, Vec<BufSink>) {
    let mut nodes = vec![p(0, 0), p(l, 0)];
    let mut sinks = vec![sink(p(l, 0), 1.0)];
    for j in 0..sides {
        let at = p(ls, 500 * (j as i32 + 1));
        nodes.push(at);
        sinks.push(sink(at, 1.0));
    }
    for at in [p(-500, -1000), p(500, -1000)] {
        nodes.push(at);
        sinks.push(sink(at, 1.0));
    }
    let n = sinks.len() as u32;
    nodes.push(p(ls, 0));
    nodes.push(p(0, -1000));
    let (s, q) = (n + 1, n + 2);
    let mut edges = vec![(0, s), (s, 1)];
    for j in 0..sides as u32 {
        edges.push((s, 2 + j));
    }
    edges.push((0, q));
    edges.push((q, n - 1));
    edges.push((q, n));
    (Tree { nodes, edges }, sinks)
}

#[test]
fn branch_rules_free_and_isolate() {
    let (m, cells) = real();
    let t = LibCellId::new(1);
    let mut k = knobs(Variant::ChainBranch);
    let free = build(&m, &cells, &k);
    k.branch = Branch::Isolate;
    let iso = build(&m, &cells, &k);
    let class = free.class_of(0, t).unwrap();
    let x = free.chain(0, t).unwrap().x_dbu as i32;
    let (l, ls) = (6 * x, 3 * x);
    let alone = two_pin(l);
    let a = run(&free, class, &[sink(p(l, 0), 1.0)], BufWire::Tree(&alone));
    let a_iso = run(&iso, class, &[sink(p(l, 0), 1.0)], BufWire::Tree(&alone));
    for sides in [1_usize, 2] {
        let (tree, sinks) = branchy(l, ls, sides);
        let f = run(&free, class, &sinks, BufWire::Tree(&tree));
        let i = run(&iso, class, &sinks, BufWire::Tree(&tree));
        assert!(f.est.is_some() && i.est.is_some());
        let row = free.row(0, class, f64::from(l)).unwrap();
        let term = free.chain(0, row.cell).unwrap().iso_ps;
        for e in 0..2 {
            // Free: D(L) whatever the side branches.
            assert_eq!(f.sinks[e][0].delay0_ps, a.sinks[e][0].delay0_ps);
            // Isolate: one term per side branch on the path; the branch at `q` is off it.
            let d = f64::from(i.sinks[e][0].delay0_ps) - f64::from(a_iso.sinks[e][0].delay0_ps);
            assert!(
                (d - sides as f64 * term[e]).abs() < 1e-3,
                "{sides}: {d} {}",
                term[e]
            );
            assert!(term[e] > 0.0);
        }
    }
    // A side branch inside the first segment is the driver's load, not a term.
    let a = free.row(0, class, f64::from(l)).unwrap().first_dbu;
    assert!(a > 2.0, "{a}");
    let (tree, sinks) = branchy(l, (a / 2.0) as i32, 1);
    let i = run(&iso, class, &sinks, BufWire::Tree(&tree));
    for e in 0..2 {
        assert_eq!(i.sinks[e][0].delay0_ps, a_iso.sinks[e][0].delay0_ps);
    }
}

#[test]
fn gain_depth_is_the_ideal_tree_plus_its_root() {
    let g = 4.0;
    for (h, want) in [
        (1.0, 0.0),
        (4.0, 0.0),
        (4.5, 2.0),
        (16.0, 2.0),
        (16.5, 3.0),
        (64.0, 3.0),
        (65.0, 4.0),
    ] {
        assert_eq!(gain_levels(h, g, Depth::Ceil), want, "{h}");
        if h > g {
            let ideal = craft_db::library::ideal_tree_stages(h, g);
            assert_eq!(gain_levels(h, g, Depth::Ceil), f64::from(ideal + 1));
        }
    }
    assert_eq!(gain_levels(4.0, g, Depth::Continuous), 0.0);
    assert!((gain_levels(32.0, g, Depth::Continuous) - 2.5).abs() < 1e-12);
    assert_eq!(gain_buffers(20.0, g), 5 + 2 + 1);
    assert_eq!(gain_buffers(4.0, g), 0);
    // On a net without places: every sink takes the levels at the driver.
    let (m, cells) = real();
    let model = build(&m, &cells, &knobs(Variant::ChainGain));
    let gi = model.gain(0).unwrap().clone();
    let n = 40;
    let sinks: Vec<BufSink> = (0..n)
        .map(|_| BufSink {
            at: None,
            cap_ff: [1.0; 2],
        })
        .collect();
    let r = run(&model, 0, &sinks, BufWire::None);
    let est = r.est.unwrap();
    let h = f64::from(n) / gi.in_cap_ff;
    let lv = gain_levels(h, 4.0, Depth::Ceil);
    assert!(lv >= 2.0);
    assert_eq!(est.driver_load_ff, [gi.in_cap_ff; 2]);
    assert_eq!(est.buffers, gain_buffers(h, 4.0));
    assert_eq!(
        r.area_at,
        [(NET_WIDE, f64::from(est.buffers) * gi.area_um2)]
    );
    // The hop by hand at two driver slews: the root level at the driver slew, the other
    // levels at the gain cell's own slew, each driving `gain` times its input.
    let s_g = model.chain(0, gi.cell).unwrap().slew_ps;
    let level = |s: f64, e: usize| {
        m.detail(
            gi.cell,
            p(0, 0),
            &[StageSink {
                at: p(0, 0),
                cap_ff: 4.0 * gi.in_cap_ff,
                pin: None,
            }],
            s,
        )
        .delay_ps[e]
    };
    for e in 0..2 {
        for drv in [0.0, 50.0] {
            let hand = level(drv, e) + (lv - 1.0) * level(s_g[e], e);
            let got = r.sinks[e][0].delay_ps(drv);
            assert!(
                (got - hand).abs() < 1e-3,
                "edge {e} slew {drv}: {got} {hand}"
            );
        }
        assert_eq!(r.sinks[e][0].slew_ps, gi.slew_ps[e] as f32);
    }
}

#[test]
fn buffers_are_counted_once_per_tree_edge() {
    let (m, cells) = real();
    let model = build(&m, &cells, &knobs(Variant::ChainBranch));
    let t = model.tail(0).unwrap();
    let class = model.class_of(0, t).unwrap();
    let x = model.chain(0, t).unwrap().x_dbu as i32;
    // A chain.
    let l = 5 * x;
    let tree = two_pin(l);
    let r = run(&model, class, &[sink(p(l, 0), 1.0)], BufWire::Tree(&tree));
    let row = model.row(0, class, f64::from(l)).unwrap();
    let area = cells[row.cell.raw() as usize].area_um2;
    let est = r.est.unwrap();
    assert_eq!(est.buffers, row.k);
    assert_eq!(r.area_at, [(0, f64::from(row.k) * area)]);
    assert_eq!(est.area_um2, f64::from(row.k) * area);
    // A shared trunk: driver to `s` at 4x, then two sinks at 5x along x and 1x up.
    let tree = Tree {
        nodes: vec![p(0, 0), p(5 * x, 0), p(4 * x, x), p(4 * x, 0)],
        edges: vec![(0, 3), (3, 1), (3, 2)],
    };
    let sinks = [sink(p(5 * x, 0), 1.0), sink(p(4 * x, x), 1.0)];
    let r = run(&model, class, &sinks, BufWire::Tree(&tree));
    let est = r.est.unwrap();
    let (a, sp) = (
        row.first_dbu,
        (f64::from(l) - row.first_dbu) / f64::from(row.k),
    );
    // The repeaters of the chain of the longest path, `a + j sp` for `j < k`, on the edge
    // whose path span `(lo, hi]` holds them.
    let on = |lo: f64, hi: f64| {
        (0..row.k)
            .map(|j| a + f64::from(j) * sp)
            .filter(|&d| d > lo && d <= hi)
            .count() as u32
    };
    let (trunk, b1, b2) = (
        on(0.0, f64::from(4 * x)),
        on(f64::from(4 * x), f64::from(5 * x)),
        on(f64::from(4 * x), f64::from(5 * x)),
    );
    // Both sinks are 5x away: each path holds the chain's k repeaters, the trunk's once.
    assert_eq!(trunk + b1, row.k);
    assert_eq!(trunk + b2, row.k);
    // One decoupling buffer at `s` (two children, beyond the first segment).
    assert_eq!(est.buffers, trunk + b1 + b2 + 1);
    let want: Vec<(u32, f64)> = [(0, trunk + 1), (1, b1), (2, b2)]
        .into_iter()
        .filter(|&(_, n)| n > 0)
        .map(|(e, n)| (e, f64::from(n) * area))
        .collect();
    assert_eq!(r.area_at, want);
    // The two-sink net shares the trunk: fewer repeaters than two chains of the same lengths.
    assert!(est.buffers < 2 * row.k + 1);
    // A chain holds its row's count at every length, whatever the rounding of the spacing.
    let mut chains = 0;
    for l in (x / 2..12 * x).step_by(997) {
        let tree = two_pin(l);
        let r = run(&model, class, &[sink(p(l, 0), 1.0)], BufWire::Tree(&tree));
        let row = model.row(0, class, f64::from(l)).unwrap();
        if let Some(est) = r.est {
            assert_eq!(est.buffers, row.k, "length {l}");
            chains += 1;
        }
    }
    assert!(chains > 50, "{chains}");
    // A node on a repeater's place: the repeater is counted once, on the edge into it.
    let l = 5 * x;
    let row = model.row(0, class, f64::from(l)).unwrap();
    let a = row.first_dbu as i32;
    assert_eq!(f64::from(a), row.first_dbu);
    let tree = Tree {
        nodes: vec![p(0, 0), p(l, 0), p(a, 0)],
        edges: vec![(0, 2), (2, 1)],
    };
    let r = run(&model, class, &[sink(p(l, 0), 1.0)], BufWire::Tree(&tree));
    assert_eq!(r.est.unwrap().buffers, row.k);
    assert_eq!(r.area_at[0].0, 0);
}

#[test]
fn the_cluster_tree_has_the_level_cut_of_opt_buffer() {
    // Lumped cells with a wire, no wire slew: the characterised stage (linear fits, the wire
    // capacitance over the Steiner length) is exact for the cut and the choice.
    let m = Elm::new(
        vec![
            Lin {
                s0: 5.0,
                ..lin(1.0, 10.0)
            },
            Lin {
                s0: 5.0,
                ..lin(0.4, 14.0)
            },
        ],
        1e-4,
        2e-5,
    );
    // The larger cell takes clusters up to 12 fF (gain 4 on 3 fF), the smaller one up to 8 fF.
    let mut cells = vec![cell(0, 1.0, 1.0), cell(1, 2.0, 3.0)];
    cells[0].out_max_cap = 8.0;
    cells[1].out_max_cap = 12.0;
    let k = knobs(Variant::ClusterTree);
    let model = build(&m, &cells, &k);
    assert!(model.dropped().is_empty(), "{:?}", model.dropped());
    let sinks: Vec<BufSink> = (0..58)
        .map(|i| sink(p(1000 * (i % 8), 1000 * (i / 8)), 1.0))
        .collect();
    let levels = model.cluster_levels(0, p(0, 0), &sinks).unwrap().unwrap();
    assert!(levels.len() >= 3, "{}", levels.len());
    let bk = BuildKnobs {
        share: k.share,
        gain: k.gain,
        max_fanout: f64::INFINITY,
        logical: false,
        steiner: k.steiner,
        full: false,
        critical_slack: 0.0,
        vg: false,
        dp_sinks: 0,
        step_dbu: 0,
        segments: 0,
        punch: false,
        curve_terms: k.curve_terms,
    };
    let cx = Cx {
        model: &m,
        bmax: &cells[largest(&cells)],
        knobs: &bk,
        lut: Lut::load().unwrap(),
    };
    let by_area = sc_buffer::choose::by_area(&cells);
    let mut picked = std::collections::BTreeSet::new();
    for (i, lv) in levels[..levels.len() - 1].iter().enumerate() {
        let order = cx.order(p(0, 0), &lv.terms);
        assert_eq!(cx.cut(&lv.terms, &order).unwrap(), lv.clusters, "level {i}");
        let next = &levels[i + 1].terms;
        assert_eq!(next.len(), lv.clusters.len());
        // Each cluster's buffer is the stage `buffer`'s choice, and its input the next terminal.
        for (j, c) in lv.clusters.iter().enumerate() {
            if c.len() == 1 {
                assert_eq!(lv.buffer[j], None);
                assert_eq!(next[j], lv.terms[c[0]]);
                continue;
            }
            let at = sc_buffer::cluster::centroid(c.iter().map(|&t| lv.terms[t].at));
            let mut ss = Vec::new();
            for &t in c {
                lv.terms[t].sinks_into(&mut ss);
            }
            let st = sc_buffer::choose::Stage {
                at,
                sinks: &ss,
                fanout: c.len() as f64,
                min_trans: f64::INFINITY,
            };
            let want =
                sc_buffer::choose::pick(&cx, &cells, &by_area, largest(&cells), &st).unwrap();
            assert_eq!(lv.buffer[j], Some(want), "level {i} cluster {j}");
            let src = sc_buffer::Src::Buf(j as u32);
            assert_eq!(next[j], cells[want].input_term(src, at, 0.0));
            picked.insert(want);
        }
    }
    assert_eq!(
        picked.len(),
        2,
        "both cells are picked somewhere: {picked:?}"
    );
    // The net takes it: one buffer per cluster of more than one terminal.
    let r = run(&model, 0, &sinks, BufWire::None);
    let est = r.est.unwrap();
    let multi: usize = levels
        .iter()
        .map(|l| l.clusters.iter().filter(|c| c.len() > 1).count())
        .sum();
    assert_eq!(est.buffers as usize, multi);
}

#[test]
fn selection_short_light_nets_stay_and_a_broken_limit_selects() {
    // One cell, slow at gain, a small capacitance limit.
    let m = Elm::new(vec![lin(0.1, 500.0)], 1e-4, 2e-4);
    let mut cells = vec![cell(0, 1.0, 1.0)];
    cells[0].out_max_cap = 10.0;
    let model = build(&m, &cells, &knobs(Variant::ChainGain));
    let star = |n: usize| -> Vec<BufSink> {
        (0..n)
            .map(|_| BufSink {
                at: None,
                cap_ff: [2.0; 2],
            })
            .collect()
    };
    // 6 fF: two levels of gain cost more than the load, and no limit breaks.
    assert_eq!(run(&model, 0, &star(3), BufWire::None).est, None);
    // 16 fF breaks the limit; the gain tree meets it.
    assert!(run(&model, 0, &star(8), BufWire::None).est.is_some());
    // A short light two-pin net.
    let t = two_pin(100);
    assert_eq!(
        run(&model, 0, &[sink(p(100, 0), 1.0)], BufWire::Tree(&t)).est,
        None
    );
}

/// `SplitMix64`, a fixed-seed generator for the property test.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The driver stage (the class's fit at the load) plus the worst hop, larger edge; the
/// unbuffered path when the net is not selected.
fn total(model: &Characterised, class: u8, r: &Res, unbuf_load: f64, unbuf_hop: [f64; 2]) -> f64 {
    let cells = model.chain(0, LibCellId::new(u32::from(class))).unwrap();
    let mut w = f64::NEG_INFINITY;
    for e in 0..2 {
        let (load, hop) = match r.est {
            Some(est) => (est.driver_load_ff[e], None),
            None => (unbuf_load, Some(unbuf_hop[e])),
        };
        let d = cells.drive0_ps[e] + cells.drive_ps_per_ff[e] * load;
        let s = cells.dslew0_ps[e] + cells.dslew_ps_per_ff[e] * load;
        let h = hop.unwrap_or_else(|| {
            r.sinks[e]
                .iter()
                .map(|x| x.delay_ps(s))
                .fold(f64::NEG_INFINITY, f64::max)
        });
        w = w.max(d + h);
    }
    w
}

#[test]
fn delay_is_monotone_in_length_and_in_sinks() {
    let (m, cells) = real();
    let model = build(&m, &cells, &knobs(Variant::All));
    let mut rng = Rng(20_261_106);
    let x = model.chain(0, model.tail(0).unwrap()).unwrap().x_dbu as u64;
    let c_ref = model.c_ref(0).unwrap();
    let cw = model.wire_ff_per_dbu(0).unwrap();
    for _ in 0..200 {
        let class = rng.below(2) as u8;
        let mut l = [rng.below(30 * x) as i32, rng.below(30 * x) as i32];
        l.sort_unstable();
        let tot = |l: i32| {
            let t = two_pin(l);
            let r = run(&model, class, &[sink(p(l, 0), c_ref)], BufWire::Tree(&t));
            let row = model.row(0, class, f64::from(l)).unwrap();
            let s = model.chain(0, LibCellId::new(u32::from(class))).unwrap();
            let load = cw * f64::from(l) + c_ref;
            // The unbuffered hop at the driver slew of that load.
            let unbuf = [0, 1].map(|e| {
                let sl = s.dslew0_ps[e] + s.dslew_ps_per_ff[e] * load;
                row.k0_delay0_ps[e] + row.k0_per_slew[e] * sl
            });
            total(&model, class, &r, load, unbuf)
        };
        let (a, b) = (tot(l[0]), tot(l[1]));
        assert!(b >= a - 1e-3 * a.abs().max(1.0), "{l:?}: {a} {b}");
    }
    for _ in 0..100 {
        let n = 1 + rng.below(60) as usize;
        let caps: Vec<f64> = (0..=n).map(|_| 0.5 + rng.below(40) as f64 / 10.0).collect();
        let tot = |n: usize| {
            let sinks: Vec<BufSink> = caps[..n]
                .iter()
                .map(|&c| BufSink {
                    at: None,
                    cap_ff: [c; 2],
                })
                .collect();
            let r = run(&model, 0, &sinks, BufWire::None);
            let load: f64 = caps[..n].iter().sum();
            total(&model, 0, &r, load, [0.0; 2])
        };
        let (a, b) = (tot(n), tot(n + 1));
        assert!(b >= a - 1e-6, "{n}: {a} {b}");
    }
}

#[test]
fn characterisation_calls_are_counted_against_the_stated_cost() {
    let (m, cells) = real();
    let model = build(&m, &cells, &knobs(Variant::All));
    let made = m.calls.load(Ordering::Relaxed);
    assert_eq!(model.calls(), made);
    // The bound stated in the module documentation, both edges counted.
    let n = cells.len() as u64;
    let s = 90;
    let rounds = u64::from(MAX_ROUNDS);
    let rows = (STEPS * MAX_SPACINGS + 1) as u64;
    let k = 3 * MAX_SPACINGS as u64;
    let bound = 2
        * (n * rounds * (s + 62 + rounds)
            + 7 * n
            + n * (s + 62)
            + n * rows * (n * 3 * (k + 1) + 6));
    assert!(made <= bound, "{made} > {bound}");
    assert!(model.table_bytes() < 64 * 1024, "{}", model.table_bytes());
    eprintln!("calls {made}, table bytes {}", model.table_bytes());
    // Ten cells, as a library's buffer list: the count stays within the bound.
    let lins: Vec<Lin> = (0..10)
        .map(|i| Lin {
            beta: 0.1,
            gamma: 0.3,
            s0: 3.0,
            ..lin(4.0 / f64::from(i + 1), 5.0 + f64::from(i))
        })
        .collect();
    let mut m = Elm::new(lins, 1e-4, 2e-4);
    m.kw = 0.5;
    let cells: Vec<BufferCell> = (0..10)
        .map(|i| cell(i, f64::from(i + 1), f64::from(i + 1)))
        .collect();

    let model = build(&m, &cells, &knobs(Variant::All));
    let made = m.calls.load(Ordering::Relaxed);
    let n = 10_u64;
    let bound = 2
        * (n * rounds * (s + 62 + rounds)
            + 7 * n
            + n * (s + 62)
            + n * rows * (n * 3 * (k + 1) + 6));
    assert_eq!(model.calls(), made);
    assert!(made <= bound, "{made} > {bound}");
    assert!(model.table_bytes() < 64 * 1024, "{}", model.table_bytes());
    eprintln!(
        "ten cells: calls {made}, table bytes {}",
        model.table_bytes()
    );
}

#[test]
fn the_fingerprint_covers_the_tables_and_the_knobs() {
    let (m, cells) = real();
    let a = build(&m, &cells, &knobs(Variant::All));
    let b = build(&m, &cells, &knobs(Variant::All));
    assert_eq!(a.fingerprint(), b.fingerprint());
    let mut k = knobs(Variant::All);
    k.branch = Branch::Isolate;
    assert_ne!(a.fingerprint(), build(&m, &cells, &k).fingerprint());
    // The tree of the wire estimate (`timing.estimate_tree`) is in the key: the minimum-length
    // tree and the shallow one of the Prim-Dijkstra knobs give two models.
    let mut k = knobs(Variant::All);
    k.steiner = SteinerKnobs::min_length();
    assert_ne!(a.fingerprint(), build(&m, &cells, &k).fingerprint());
    let mut m2 = real().0;
    m2.r *= 1.01;
    assert_ne!(
        a.fingerprint(),
        build(&m2, &cells, &knobs(Variant::All)).fingerprint()
    );
}
