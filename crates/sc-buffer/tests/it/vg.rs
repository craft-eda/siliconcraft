//! The dynamic program on hand cases, against a brute force over all candidate subsets.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    clippy::assert_is_empty,
    clippy::doc_markdown,
    clippy::only_used_in_recursion,
    reason = "test code"
)]

use sc_api::diag::Diagnostic;
use sc_buffer::vg::{Extra, Shape, Solution, Source, Vg};
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, Src, StageDetail, StageModel, StageSink, Term};
use sc_core::geom::Point;
use sc_core::id::LibCellId;
use sc_steiner::{Lut, SteinerKnobs};

/// A lumped stage: load is the sum of the pin capacitances, the delay of a buffer is
/// `d0[cell] + 0.1 * load`, the slew `0.5 * load`. The wire has the given unit RC.
struct Lin {
    d0: Vec<f64>,
    rc: (f64, f64),
}

impl StageModel for Lin {
    fn stage_detail(
        &self,
        cell: LibCellId,
        _at: Point,
        sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        Ok(StageDetail::uniform(
            load,
            self.d0[cell.raw() as usize] + 0.1 * load,
            0.5 * load,
            sinks.len(),
        ))
    }

    fn driver_stage_detail(
        &self,
        _cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        _at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        Ok(StageDetail::uniform(load, 0.0, 0.5 * load, sinks.len()))
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.rc
    }
}

fn buf(id: u32, area: f64, max_cap: f64, max_trans: f64) -> BufferCell {
    BufferCell {
        cell: LibCellId::new(id),
        name: format!("B{id}"),
        area_um2: area,
        in_cap_ff: 1.0,
        in_fanout: 1.0,
        in_max_trans: f64::INFINITY,
        out_max_cap: max_cap,
        out_max_fanout: f64::INFINITY,
        out_max_trans: max_trans,
        in_off: Point { x: 0, y: 0 },
        out_off: Point { x: 0, y: 0 },
    }
}

fn knobs(full: bool, step: i64) -> BuildKnobs {
    BuildKnobs {
        share: 1.0,
        gain: 100.0,
        max_fanout: f64::INFINITY,
        logical: false,
        steiner: SteinerKnobs::new(12, 0.3),
        full,
        critical_slack: 0.0,
        vg: true,
        dp_sinks: 64,
        punch: true,
        curve_terms: 8192,
        step_dbu: step,
        segments: 0,
    }
}

fn term(i: u32, x: i32, y: i32, cap: f64, q: f64) -> Term {
    Term {
        src: Src::Buf(i),
        at: Point { x, y },
        cap_ff: cap,
        fanout: 1.0,
        max_trans: f64::INFINITY,
        q_ps: q,
        pts: None,
    }
}

fn driver(max_cap: f64, max_trans: f64) -> DriverIn {
    DriverIn {
        cell: LibCellId::new(0),
        out_pin: 0,
        pin: 0,
        max_trans,
        max_cap,
        max_fanout: f64::INFINITY,
    }
}

fn bufs_of(s: &Solution) -> Vec<(Point, u32)> {
    let mut v = s.buffers();
    v.sort_by_key(|(p, b)| (p.x, p.y, *b));
    v
}

/// Two sinks on a line, the entry at 0. Elmore by hand with 1 kOhm and 0.5 fF per 500 units
/// (rw 0.002, cw 0.001): see the numbers in the asserts.
///
/// Sink `S1` at 2000 (1 fF, required 0), `S2` at 1000 (1 fF, required 1000). Candidates
/// every 500 units. A buffer of delay 1 ps (`d0 = 0.9` plus `0.1 * 1 fF`) and input
/// capacitance 1 fF.
///
/// - No buffer: S1 to 1500: q = -(0.25 + 1) = -1.25, c = 1.5; to S2: q = -1.25 - (0.25 +
///   1.5) = -3, c = 2; joined with S2: c = 3; to 500: q = -3 - (0.25 + 3) = -6.25; to the
///   entry: q = -6.25 - (0.25 + 3.5) = -10.
/// - A buffer at 500: the model's load is the pin sum, 2 fF, delay 0.9 + 0.2 = 1.1:
///   q_in = -6.25 - 1.1 = -7.35; to the entry: -7.35 - (0.25 + 1) = -8.6.
/// - A buffer at 1500 only: load 1, delay 1.0, q_in = -1.25 - 1.0 = -2.25, c = 1; to S2:
///   -2.25 - 1.25 = -3.5, c = 1.5; joined: c = 2.5; to 500: -3.5 - 2.75 = -6.25, c = 3; to
///   the entry: -6.25 - 3.25 = -9.5.
///
/// The best is one buffer at 500: -8.6 ps.
#[test]
fn two_sinks_by_hand() {
    let m = Lin {
        d0: vec![0.9],
        rc: (0.002, 0.001),
    };
    let bufs = [buf(0, 2.0, 1e9, f64::INFINITY)];
    let k = knobs(true, 500);
    let terms = [term(0, 2000, 0, 1.0, 0.0), term(1, 1000, 0, 1.0, 1000.0)];
    let lut = Lut::load().unwrap();
    let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
    };
    let out = vg
        .solve(
            Source::Driver(driver(1e9, f64::INFINITY)),
            &shape,
            &terms,
            &Extra::default(),
        )
        .unwrap();
    let s = out.sol.unwrap();
    assert_eq!(bufs_of(&s), [(Point { x: 500, y: 0 }, 0)]);
    assert!((s.q - -8.6).abs() < 1e-9, "{}", s.q);
    assert!((s.cost - 2.0).abs() < 1e-12);
    // A slower buffer (delay 5): not worth it, the unbuffered -10.
    let m = Lin {
        d0: vec![5.0],
        rc: (0.002, 0.001),
    };
    let vg = Vg { model: &m, ..vg };
    let s = vg
        .solve(
            Source::Driver(driver(1e9, f64::INFINITY)),
            &shape,
            &terms,
            &Extra::default(),
        )
        .unwrap()
        .sol
        .unwrap();
    assert!(bufs_of(&s).is_empty());
    assert!((s.q - -10.0).abs() < 1e-9, "{}", s.q);
}

/// All candidate slots of a shape, in the order: for each node its interior points, then the
/// node itself when it is a Steiner point.
fn slots(shape: &Shape, step: i64) -> Vec<(u32, Point)> {
    let mut v = Vec::new();
    for n in 0..shape.nodes.len() as u32 {
        for (p, _) in shape.interior(n, step) {
            v.push((n, p));
        }
        if n == 0 || shape.is_steiner(n) {
            v.push((n, shape.nodes[n as usize]));
        }
    }
    v
}

struct Open {
    sinks: Vec<StageSink>,
    fanout: f64,
    mt: f64,
    cost: f64,
}

/// The stage of buffer `b` at `at` over `o`, or `None` when it breaks a limit.
fn closed(m: &Lin, b: &BufferCell, at: Point, o: &Open) -> Option<Open> {
    let pins: f64 = o.sinks.iter().map(|s| s.cap_ff).sum();
    if pins > b.out_max_cap || o.fanout > b.out_max_fanout {
        return None;
    }
    let e = m.estimate(b.cell, at, &o.sinks, 0.0).unwrap();
    if e.load_ff > b.out_max_cap || e.worst_slew_ps > b.out_max_trans.min(o.mt) {
        return None;
    }
    Some(Open {
        sinks: vec![StageSink {
            at,
            cap_ff: b.in_cap_ff,
        }],
        fanout: b.in_fanout,
        mt: b.in_max_trans,
        cost: o.cost + b.area_um2,
    })
}

/// The cheapest assignment of buffers to the slots that meets the limits, by enumeration.
fn brute(
    m: &Lin,
    bufs: &[BufferCell],
    shape: &Shape,
    terms: &[Term],
    step: i64,
    d: DriverIn,
) -> Option<f64> {
    let sl = slots(shape, step);
    let nb = bufs.len() + 1;
    let total = nb.pow(sl.len() as u32);
    let mut best: Option<f64> = None;
    for code in 0..total {
        let mut c = code;
        let assign: Vec<usize> = (0..sl.len())
            .map(|_| {
                let a = c % nb;
                c /= nb;
                a
            })
            .collect();
        if let Some(cost) = eval_root(m, bufs, shape, terms, step, &sl, &assign, d)
            && best.is_none_or(|b| cost < b)
        {
            best = Some(cost);
        }
    }
    best
}

fn eval_root(
    m: &Lin,
    bufs: &[BufferCell],
    shape: &Shape,
    terms: &[Term],
    step: i64,
    sl: &[(u32, Point)],
    assign: &[usize],
    d: DriverIn,
) -> Option<f64> {
    let o = eval(m, bufs, shape, terms, step, sl, assign, 0)?;
    let e = m
        .estimate_driver(d.cell, d.out_pin, d.pin, shape.nodes[0], &o.sinks)
        .unwrap();
    (e.load_ff <= d.max_cap && e.worst_slew_ps <= d.max_trans.min(o.mt)).then_some(o.cost)
}

fn eval(
    m: &Lin,
    bufs: &[BufferCell],
    shape: &Shape,
    terms: &[Term],
    step: i64,
    sl: &[(u32, Point)],
    assign: &[usize],
    v: u32,
) -> Option<Open> {
    let vi = v as usize;
    let mut acc: Option<Open> = None;
    if (1..=shape.n).contains(&vi) {
        let t = &terms[vi - 1];
        acc = Some(Open {
            sinks: vec![StageSink {
                at: t.at,
                cap_ff: t.cap_ff,
            }],
            fanout: t.fanout,
            mt: t.max_trans,
            cost: 0.0,
        });
    }
    for &c in &shape.children[vi] {
        let mut o = eval(m, bufs, shape, terms, step, sl, assign, c)?;
        for (k, (n, at)) in sl.iter().enumerate() {
            // Interior slots of the edge above `c`; the node slot of `c` itself comes first
            // in `eval(c)` below.
            if *n == c && !(shape.is_steiner(c) && *at == shape.nodes[c as usize]) && assign[k] > 0
            {
                o = closed(m, &bufs[assign[k] - 1], *at, &o)?;
            }
        }
        acc = Some(match acc {
            None => o,
            Some(mut a) => {
                a.sinks.extend(o.sinks);
                a.fanout += o.fanout;
                a.mt = a.mt.min(o.mt);
                a.cost += o.cost;
                a
            }
        });
    }
    let mut o = acc?;
    if v == 0 || shape.is_steiner(v) {
        for (k, (n, at)) in sl.iter().enumerate() {
            if *n == v && *at == shape.nodes[vi] && assign[k] > 0 {
                o = closed(m, &bufs[assign[k] - 1], *at, &o)?;
            }
        }
    }
    Some(o)
}

/// A small deterministic generator.
struct Rng(u64);
impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

struct Case {
    terms: Vec<Term>,
    step: i64,
}

/// Random nets of 3 to 5 sinks whose slots are at most 6.
fn cases() -> Vec<Case> {
    let lut = Lut::load().unwrap();
    let mut r = Rng(7);
    let mut out = Vec::new();
    while out.len() < 40 {
        let n = 3 + r.next(3) as usize;
        let terms: Vec<Term> = (0..n)
            .map(|i| term(i as u32, r.next(4000) as i32, r.next(4000) as i32, 1.0, 0.0))
            .collect();
        for step in [1000, 1500, 2000, 3000] {
            let k = knobs(false, step);
            let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
            let c = slots(&shape, step).len();
            if (3..=6).contains(&c) {
                out.push(Case { terms, step });
                break;
            }
        }
    }
    out
}

fn run(case: &Case, by_cost: bool) -> (Option<f64>, Option<f64>) {
    let m = Lin {
        d0: vec![3.0, 1.0],
        rc: (0.0, 0.0),
    };
    // B0: small and slow; B1: the same input, faster, larger. Limits make some stages need B1.
    let bufs = [
        buf(0, 2.0, 3.0, f64::INFINITY),
        buf(1, 3.0, 5.0, f64::INFINITY),
    ];
    let k = knobs(false, case.step);
    let lut = Lut::load().unwrap();
    let shape = Shape::new(Point { x: 0, y: 0 }, &case.terms, &k, lut);
    let d = driver(2.0, f64::INFINITY);
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: by_cost,
    };
    let got = vg
        .solve(Source::Driver(d), &shape, &case.terms, &Extra::default())
        .unwrap()
        .sol
        .map(|s| s.cost);
    (got, brute(&m, &bufs, &shape, &case.terms, case.step, d))
}

#[test]
fn the_dp_meets_the_limits_at_the_least_cost_like_the_brute_force() {
    let mut buffered = 0;
    for (i, c) in cases().iter().enumerate() {
        let (got, want) = run(c, true);
        assert_eq!(got, want, "case {i}");
        if want.is_some_and(|w| w > 0.0) {
            buffered += 1;
        }
    }
    assert!(buffered >= 5, "only {buffered} cases need a buffer");
}

/// The mutation: a prune that ignores the cost drops a cheaper solution, and the brute force
/// sees it.
#[test]
fn a_prune_that_drops_a_non_dominated_solution_fails_the_brute_force() {
    let n = cases()
        .iter()
        .filter(|c| {
            let (got, want) = run(c, false);
            got != want
        })
        .count();
    assert!(n > 0);
}

#[test]
fn nothing_fits_gives_no_solution() {
    // A driver that cannot drive even one buffer input, and nothing to buffer with.
    let m = Lin {
        d0: vec![1.0],
        rc: (0.0, 0.0),
    };
    let bufs = [buf(0, 2.0, 3.0, f64::INFINITY)];
    let k = knobs(false, 500);
    let terms = [term(0, 2000, 0, 5.0, 0.0)];
    let lut = Lut::load().unwrap();
    let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
    };
    let out = vg
        .solve(
            Source::Driver(driver(2.0, f64::INFINITY)),
            &shape,
            &terms,
            &Extra::default(),
        )
        .unwrap();
    assert!(out.sol.is_none());
}

/// The work on a line of growing length (candidates every 500 units), in both modes. The
/// numbers are printed for the design page.
#[test]
fn the_work_counter_on_a_size_sweep() {
    let m = Lin {
        d0: vec![3.0, 1.0],
        rc: (0.002, 0.001),
    };
    let bufs = [
        buf(0, 2.0, 30.0, f64::INFINITY),
        buf(1, 3.0, 60.0, f64::INFINITY),
    ];
    let lut = Lut::load().unwrap();
    for full in [true, false] {
        let mut rows = Vec::new();
        for len in [10_000, 20_000, 40_000, 80_000] {
            let k = knobs(full, 500);
            let terms = [term(0, len, 0, 1.0, 0.0)];
            let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
            let vg = Vg {
                model: &m,
                buffers: &bufs,
                knobs: &k,
                prune_by_cost: true,
            };
            let out = vg
                .solve(
                    Source::Driver(driver(1e9, f64::INFINITY)),
                    &shape,
                    &terms,
                    &Extra::default(),
                )
                .unwrap();
            rows.push((out.candidates, out.work));
        }
        eprintln!("full {full}: (candidates, work) {rows:?}");
        // Superlinear and below cubic when the candidates double.
        for w in rows.windows(2) {
            let ratio = w[1].1 as f64 / w[0].1 as f64;
            assert!(ratio > 2.0 && ratio < 8.0, "{rows:?}");
        }
    }
}

/// Sinks on top of the entry have no edge to buffer on; a buffer at the entry splits them from
/// the driver. A fixed load on the input net counts in the driver stage and cannot move.
#[test]
fn a_buffer_at_the_entry_serves_sinks_on_top_of_the_driver() {
    let m = Lin {
        d0: vec![1.0],
        rc: (0.0, 0.0),
    };
    let bufs = [buf(0, 2.0, 5.0, f64::INFINITY)];
    let k = knobs(false, 500);
    let terms = [
        term(0, 0, 0, 1.0, 0.0),
        term(1, 0, 0, 1.0, 0.0),
        term(2, 0, 0, 1.0, 0.0),
    ];
    let lut = Lut::load().unwrap();
    let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
    };
    // The driver takes 2 fF: three sinks need the buffer.
    let s = vg
        .solve(
            Source::Driver(driver(2.0, f64::INFINITY)),
            &shape,
            &terms,
            &Extra::default(),
        )
        .unwrap()
        .sol
        .unwrap();
    assert_eq!(bufs_of(&s), [(Point { x: 0, y: 0 }, 0)]);
    // Two sinks fit the driver alone; with a fixed 1 fF load they do not.
    let two = &terms[..2];
    let shape = Shape::new(Point { x: 0, y: 0 }, two, &k, lut);
    let free = Extra::default();
    let s = vg
        .solve(
            Source::Driver(driver(2.0, f64::INFINITY)),
            &shape,
            two,
            &free,
        )
        .unwrap()
        .sol
        .unwrap();
    assert!(bufs_of(&s).is_empty());
    let fixed = Extra {
        sinks: vec![StageSink {
            at: Point { x: 0, y: 0 },
            cap_ff: 1.0,
        }],
        fanout: 1.0,
        mt: f64::INFINITY,
    };
    let s = vg
        .solve(
            Source::Driver(driver(2.0, f64::INFINITY)),
            &shape,
            two,
            &fixed,
        )
        .unwrap()
        .sol
        .unwrap();
    assert_eq!(bufs_of(&s).len(), 1);
}

/// The load of a stage is the pin capacitance plus `cw` fF per unit of distance from the
/// driver to each pin (a star); no delay, no slew.
struct StarWire {
    cw: f64,
}

impl StarWire {
    fn load(&self, at: Point, sinks: &[StageSink]) -> f64 {
        sinks
            .iter()
            .map(|s| s.cap_ff + self.cw * f64::from((s.at.x - at.x).abs() + (s.at.y - at.y).abs()))
            .sum()
    }
}

impl StageModel for StarWire {
    fn stage_detail(
        &self,
        _cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        Ok(StageDetail::uniform(
            self.load(at, sinks),
            0.0,
            0.0,
            sinks.len(),
        ))
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail(cell, at, sinks, 0.0)
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, self.cw)
    }
}

/// A terminal that stands for the two pins of a child segment, at (10,000, 20,000) and
/// (10,000, -20,000), 0.25 fF each, with its one place at (10,000, 0). The wire inside the
/// child (40,000 units, 4 fF) puts the driver stage (5 fF) beyond its limit when the terminal
/// stays open, and a buffer (input 3 fF) next to the child fits. Without that wire in its open
/// capacitance, the open terminal looks smaller than the buffer input everywhere along the edge
/// and drops every solution with the buffer, so the program finds none.
#[test]
fn the_open_capacitance_of_a_child_terminal_has_the_wire_inside_it() {
    let m = StarWire { cw: 0.0001 };
    let mut b = buf(0, 2.0, 6.0, f64::INFINITY);
    b.in_cap_ff = 3.0;
    let bufs = [b];
    let k = knobs(false, 1000);
    let mut t = term(0, 10_000, 0, 0.5, 0.0);
    t.pts = Some(
        [20_000, -20_000]
            .map(|y| StageSink {
                at: Point { x: 10_000, y },
                cap_ff: 0.25,
            })
            .to_vec()
            .into(),
    );
    let terms = [t];
    let lut = Lut::load().unwrap();
    let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
    };
    let s = vg
        .solve(
            Source::Driver(driver(5.0, f64::INFINITY)),
            &shape,
            &terms,
            &Extra::default(),
        )
        .unwrap()
        .sol
        .expect("a buffer next to the child fits");
    // One buffer on the edge, at least 3000 units from the entry: its stage has 0.5 fF of pins
    // and at most 5.4 fF of wire, the driver 3 fF and at most 0.9 fF of wire.
    let bs = bufs_of(&s);
    assert_eq!(bs.len(), 1, "{bs:?}");
    assert!(
        bs[0].0.y == 0 && (3000..=9000).contains(&bs[0].0.x),
        "{bs:?}"
    );
}

/// A lumped model that records where each buffer stage starts and where its sinks are.
struct Recorder {
    calls: std::sync::Mutex<Vec<(Point, Vec<StageSink>)>>,
}

impl StageModel for Recorder {
    fn stage_detail(
        &self,
        _cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        self.calls.lock().unwrap().push((at, sinks.to_vec()));
        let load = sinks.iter().map(|s| s.cap_ff).sum();
        Ok(StageDetail::uniform(load, 1.0, 0.0, sinks.len()))
    }

    fn driver_stage_detail(
        &self,
        _cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        _at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        let load = sinks.iter().map(|s| s.cap_ff).sum();
        Ok(StageDetail::uniform(load, 0.0, 0.0, sinks.len()))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
}

/// The candidates lie on the x axis; a buffer has its input pin 333 and its output pin 777
/// units above its place (input 1.25 fF, the sink 2 fF, so a solution with a buffer is not
/// dropped for the open sink). Every buffer stage the program estimates, at a candidate and at
/// the entry of a repeater chain, starts at the output pin, and every buffer input it puts on a
/// stage is at the input pin.
#[test]
fn every_stage_of_the_program_starts_and_ends_at_buffer_pins() {
    let mut b = buf(0, 2.0, 100.0, f64::INFINITY);
    b.in_cap_ff = 1.25;
    b.in_off = Point { x: 0, y: 333 };
    b.out_off = Point { x: 0, y: 777 };
    let bufs = [b];
    let k = knobs(false, 1000);
    let terms = [term(0, 5000, 0, 2.0, 0.0)];
    let lut = Lut::load().unwrap();
    let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
    let mut entry = Vec::new();
    for source in [Source::Driver(driver(100.0, f64::INFINITY)), Source::Stage] {
        let m = Recorder {
            calls: std::sync::Mutex::new(Vec::new()),
        };
        let vg = Vg {
            model: &m,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: true,
        };
        let out = vg.solve(source, &shape, &terms, &Extra::default()).unwrap();
        assert!(out.sol.is_some());
        let calls = m.calls.into_inner().unwrap();
        // The buffers at the entry, and for a chain also the stage at the entry.
        entry.push(calls.iter().filter(|c| c.0.x == 0).count());
        let mut inputs = 0;
        for (at, sinks) in &calls {
            assert_eq!(at.y, 777, "a stage starts off the output pin: {calls:?}");
            for s in sinks {
                if s.cap_ff.to_bits() == 1.25_f64.to_bits() {
                    inputs += 1;
                    assert_eq!(s.at.y, 333, "a buffer input off its pin: {calls:?}");
                } else {
                    assert_eq!(s.at, Point { x: 5000, y: 0 });
                }
            }
        }
        if matches!(source, Source::Stage) {
            assert!(
                inputs > 0,
                "the entry stage sees the buffer inputs: {calls:?}"
            );
        }
    }
    assert!(entry[0] > 0 && entry[1] > entry[0], "{entry:?}");
}
