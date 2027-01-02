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

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::vg::{Extra, Recover, Shape, Solution, Source, Vg};
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, Src, StageDetail, StageModel, StageSink, Term};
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
        width_sites: 0,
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
        timed: true,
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
            pin: None,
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
                pin: None,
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
        in_slew_ps: None,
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

/// The solutions of a candidate are expanded on several threads and numbered in the order of
/// one thread: the cost, the buffers (places and sizes), the work and the candidates are the
/// same at one and at four threads, in the area mode and in mode `full`.
#[test]
fn the_candidates_expand_the_same_on_any_thread_count() {
    let m = Lin {
        d0: vec![3.0, 1.0],
        rc: (0.0, 0.0),
    };
    let bufs = [
        buf(0, 2.0, 3.0, f64::INFINITY),
        buf(1, 3.0, 5.0, f64::INFINITY),
    ];
    let lut = Lut::load().unwrap();
    let mut buffered = 0;
    for (i, c) in cases().iter().enumerate() {
        for full in [false, true] {
            let k = knobs(full, c.step);
            let shape = Shape::new(Point { x: 0, y: 0 }, &c.terms, &k, lut);
            let vg = Vg {
                model: &m,
                buffers: &bufs,
                knobs: &k,
                prune_by_cost: true,
                in_slew_ps: None,
            };
            let at = |threads: usize| {
                craft_kernel::run_at(threads, || {
                    let out = vg
                        .solve(
                            Source::Driver(driver(2.0, f64::INFINITY)),
                            &shape,
                            &c.terms,
                            &Extra::default(),
                        )
                        .unwrap();
                    let sol = out.sol.map(|s| (bufs_of(&s), s));
                    (sol, out.work, out.candidates)
                })
                .unwrap()
            };
            let one = at(1);
            assert_eq!(
                format!("{one:?}"),
                format!("{:?}", at(4)),
                "case {i} full {full}"
            );
            if one.0.as_ref().is_some_and(|s| !s.0.is_empty()) {
                buffered += 1;
            }
        }
    }
    assert!(buffered >= 5, "only {buffered} runs place a buffer");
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
        in_slew_ps: None,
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
                in_slew_ps: None,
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
        in_slew_ps: None,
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
            pin: None,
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
                pin: None,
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
        in_slew_ps: None,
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

/// A model that records what the program asks the wire of a net for.
struct AskedWire {
    inner: StarWire,
    asked: std::sync::Mutex<Vec<(i64, usize)>>,
}

impl StageModel for AskedWire {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        self.inner.stage_detail(cell, at, sinks, in_slew_ps)
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.inner
            .driver_stage_detail(cell, out_pin, driver, at, sinks)
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.inner.wire_rc()
    }

    fn wire_rc_at(&self, length_dbu: i64, sinks: usize) -> (f64, f64) {
        self.asked.lock().unwrap().push((length_dbu, sinks));
        self.inner.wire_rc()
    }
}

/// The program reads the wire of the net it plans once, at the length of its tree and with the
/// pins on the net before a buffer: one for a pin, the pins of a child segment for its
/// terminal (two here), and the loads that stay at the entry (one here).
#[test]
fn the_wire_of_a_run_is_asked_for_the_length_and_the_pins_of_its_net() {
    let m = AskedWire {
        inner: StarWire { cw: 0.0001 },
        asked: std::sync::Mutex::new(Vec::new()),
    };
    let bufs = [buf(0, 2.0, 60.0, f64::INFINITY)];
    let k = knobs(false, 1000);
    let mut child = term(0, 10_000, 0, 0.5, 0.0);
    child.pts = Some(
        [20_000, -20_000]
            .map(|y| StageSink {
                at: Point { x: 10_000, y },
                cap_ff: 0.25,
                pin: None,
            })
            .to_vec()
            .into(),
    );
    let terms = [child, term(1, 0, 5000, 1.0, 0.0)];
    let fixed = Extra {
        sinks: vec![StageSink {
            at: Point { x: 0, y: 0 },
            cap_ff: 1.0,
            pin: None,
        }],
        fanout: 1.0,
        mt: f64::INFINITY,
    };
    let lut = Lut::load().unwrap();
    let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
        in_slew_ps: None,
    };
    vg.solve(
        Source::Driver(driver(50.0, f64::INFINITY)),
        &shape,
        &terms,
        &fixed,
    )
    .unwrap();
    // The tree: 10,000 and 5000 units of edges and 40,000 units inside the child.
    assert_eq!(shape.length(), 55_000);
    assert_eq!(*m.asked.lock().unwrap(), [(55_000, 4)]);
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
            in_slew_ps: None,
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

/// The cost and full modes on fixed nets, pinned: the stage `buffer` and `buffer_trees` run
/// these paths, and the recover mode must not change them. The numbers are those of the program
/// that takes the wire delays of its closed stages from the model (this model has none; the
/// cost mode reads the required time only to break ties).
#[test]
fn the_existing_modes_are_pinned() {
    let m = Lin {
        d0: vec![3.0, 1.0],
        rc: (0.002, 0.001),
    };
    let bufs = [
        buf(0, 2.0, 30.0, f64::INFINITY),
        buf(1, 3.0, 60.0, f64::INFINITY),
    ];
    let lut = Lut::load().unwrap();
    let mut rows = Vec::new();
    for full in [true, false] {
        let k = knobs(full, 500);
        let terms = [
            term(0, 9000, 0, 1.0, 0.0),
            term(1, 6000, 3000, 2.0, 40.0),
            term(2, 2000, 7000, 1.5, -20.0),
            term(3, 8000, 8000, 1.0, 10.0),
        ];
        let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
        let vg = Vg {
            model: &m,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: true,
            in_slew_ps: None,
        };
        let out = vg
            .solve(
                Source::Driver(driver(if full { 40.0 } else { 3.0 }, f64::INFINITY)),
                &shape,
                &terms,
                &Extra::default(),
            )
            .unwrap();
        let s = out.sol.unwrap();
        let list: Vec<String> = bufs_of(&s)
            .iter()
            .map(|(p, b)| format!("{},{},{b}", p.x, p.y))
            .collect();
        rows.push(format!(
            "{full} work={} cand={} cost={:?} q={:?} bufs={}",
            out.work,
            out.candidates,
            s.cost,
            s.q,
            list.join(";")
        ));
    }
    assert_eq!(
        rows,
        [
            "true work=267 cand=43 cost=13.0 q=-23.65 bufs=5500,7000,1;6000,500,1;6000,3500,1;\
             6000,7500,0;6500,0,0",
            "false work=180 cand=43 cost=2.0 q=-3.55 bufs=0,0,0",
        ]
    );
}

// ---- Recover mode ----

/// A table-like model without wire, with a kink: the delay of a cell is `d0 + s1 * min(load,
/// knee) + s2 * max(load - knee, 0)`. The slope of the delay over the load is `s1` below the knee
/// and `s2` above it.
struct Kink {
    d0: Vec<f64>,
    drv: f64,
    s1: f64,
    s2: f64,
    knee: f64,
    /// The slope that `min_load_slope` reports.
    report: Option<f64>,
    /// The unit RC of the wire.
    rc: (f64, f64),
}

impl Kink {
    fn delay(&self, d0: f64, load: f64) -> f64 {
        d0 + self.s1 * load.min(self.knee) + self.s2 * (load - self.knee).max(0.0)
    }
}

impl StageModel for Kink {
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
            self.delay(self.d0[cell.raw() as usize], load),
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
        Ok(StageDetail::uniform(
            load,
            self.delay(self.drv, load),
            0.5 * load,
            sinks.len(),
        ))
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.rc
    }

    fn min_load_slope(&self, _cell: LibCellId) -> Option<f64> {
        self.report
    }
}

fn kink() -> Kink {
    Kink {
        d0: vec![3.0, 1.0],
        drv: 0.0,
        s1: 0.3,
        s2: 1.0,
        knee: 2.0,
        report: Some(0.3),
        rc: (0.0, 0.0),
    }
}

const WIDTHS: [u32; 2] = [2, 3];

fn rec_bufs() -> [BufferCell; 2] {
    let mut b = [
        buf(0, 2.0, 3.0, f64::INFINITY),
        buf(1, 3.0, 5.0, f64::INFINITY),
    ];
    for (x, w) in b.iter_mut().zip(WIDTHS) {
        x.width_sites = w;
    }
    b
}

struct OpenQ {
    sinks: Vec<StageSink>,
    fanout: f64,
    mt: f64,
    sites: u64,
    q: f64,
}

fn closed_q(m: &Kink, b: &BufferCell, w: u32, at: Point, o: &OpenQ) -> Option<OpenQ> {
    let pins: f64 = o.sinks.iter().map(|s| s.cap_ff).sum();
    if pins > b.out_max_cap || o.fanout > b.out_max_fanout {
        return None;
    }
    let e = m.estimate(b.cell, at, &o.sinks, 0.0).unwrap();
    if e.load_ff > b.out_max_cap || e.worst_slew_ps > b.out_max_trans.min(o.mt) {
        return None;
    }
    Some(OpenQ {
        sinks: vec![StageSink {
            at,
            cap_ff: b.in_cap_ff,
            pin: None,
        }],
        fanout: b.in_fanout,
        mt: b.in_max_trans,
        sites: o.sites + u64::from(w),
        q: o.q - e.delay_ps,
    })
}

fn eval_q(
    m: &Kink,
    bufs: &[BufferCell],
    shape: &Shape,
    terms: &[Term],
    sl: &[(u32, Point)],
    assign: &[usize],
    v: u32,
) -> Option<OpenQ> {
    let vi = v as usize;
    let mut acc: Option<OpenQ> = None;
    if (1..=shape.n).contains(&vi) {
        let t = &terms[vi - 1];
        acc = Some(OpenQ {
            sinks: vec![StageSink {
                at: t.at,
                cap_ff: t.cap_ff,
                pin: None,
            }],
            fanout: t.fanout,
            mt: t.max_trans,
            sites: 0,
            q: t.q_ps,
        });
    }
    for &c in &shape.children[vi] {
        let mut o = eval_q(m, bufs, shape, terms, sl, assign, c)?;
        for (k, (n, at)) in sl.iter().enumerate() {
            if *n == c && !(shape.is_steiner(c) && *at == shape.nodes[c as usize]) && assign[k] > 0
            {
                let b = assign[k] - 1;
                o = closed_q(m, &bufs[b], WIDTHS[b], *at, &o)?;
            }
        }
        acc = Some(match acc {
            None => o,
            Some(mut a) => {
                a.sinks.extend(o.sinks);
                a.fanout += o.fanout;
                a.mt = a.mt.min(o.mt);
                a.sites += o.sites;
                a.q = a.q.min(o.q);
                a
            }
        });
    }
    let mut o = acc?;
    if v == 0 || shape.is_steiner(v) {
        for (k, (n, at)) in sl.iter().enumerate() {
            if *n == v && *at == shape.nodes[vi] && assign[k] > 0 {
                let b = assign[k] - 1;
                o = closed_q(m, &bufs[b], WIDTHS[b], *at, &o)?;
            }
        }
    }
    Some(o)
}

/// Every assignment of buffers to slots that meets the limits: (sites, root q).
fn all_roots(
    m: &Kink,
    bufs: &[BufferCell],
    shape: &Shape,
    terms: &[Term],
    step: i64,
) -> Vec<(u64, f64)> {
    let sl = slots(shape, step);
    let nb = bufs.len() + 1;
    let total = nb.pow(sl.len() as u32);
    let d = driver(4.0, f64::INFINITY);
    let mut out = Vec::new();
    for code in 0..total {
        let mut c = code;
        let assign: Vec<usize> = (0..sl.len())
            .map(|_| {
                let a = c % nb;
                c /= nb;
                a
            })
            .collect();
        let Some(o) = eval_q(m, bufs, shape, terms, &sl, &assign, 0) else {
            continue;
        };
        let e = m
            .estimate_driver(d.cell, d.out_pin, d.pin, shape.nodes[0], &o.sinks)
            .unwrap();
        if e.load_ff <= d.max_cap && e.worst_slew_ps <= d.max_trans.min(o.mt) {
            out.push((o.sites, o.q - e.delay_ps));
        }
    }
    out
}

/// The cheapest root at or above the floor, the larger q among equals.
fn best_at(roots: &[(u64, f64)], floor: f64) -> Option<(u64, f64)> {
    roots
        .iter()
        .copied()
        .filter(|r| r.1 >= floor)
        .min_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)))
}

struct RecCase {
    case: Case,
    floor: f64,
    want: Option<(u64, f64)>,
}

/// The floors of a net, from its best required time: tight, a little below, well below, and one
/// that nothing reaches.
const SLACKS: [f64; 4] = [0.1, 1.0, 6.0, -1.0];

/// The nets of `cases` with random required times and a floor of the best required time minus
/// 0.1 ps: a few buffers fewer than the fastest tree.
fn rec_cases() -> Vec<RecCase> {
    let m = kink();
    let bufs = rec_bufs();
    let lut = Lut::load().unwrap();
    let mut r = Rng(11);
    let mut out = Vec::new();
    for mut case in cases() {
        for t in &mut case.terms {
            t.q_ps = r.next(40) as f64;
            t.cap_ff = 1.5;
        }
        let k = knobs(false, case.step);
        let shape = Shape::new(Point { x: 0, y: 0 }, &case.terms, &k, lut);
        let roots = all_roots(&m, &bufs, &shape, &case.terms, case.step);
        let qmax = roots.iter().map(|r| r.1).fold(f64::NEG_INFINITY, f64::max);
        for slack in SLACKS {
            let floor = qmax - slack;
            let want = best_at(&roots, floor);
            out.push(RecCase {
                case: Case {
                    terms: case.terms.clone(),
                    step: case.step,
                },
                floor,
                want,
            });
        }
    }
    out
}

fn solve_rec(
    m: &Kink,
    rc: &RecCase,
    r_min: Option<f64>,
    quadratic: bool,
    by_cost: bool,
) -> (Option<(u64, f64)>, u64) {
    solve_rec_max(m, rc, r_min, quadratic, by_cost, None, 0.0)
}

fn solve_rec_max(
    m: &dyn StageModel,
    rc: &RecCase,
    r_min: Option<f64>,
    quadratic: bool,
    by_cost: bool,
    max_sites: Option<u64>,
    drv_min_ps: f64,
) -> (Option<(u64, f64)>, u64) {
    let bufs = rec_bufs();
    let k = knobs(false, rc.case.step);
    let shape = Shape::new(
        Point { x: 0, y: 0 },
        &rc.case.terms,
        &k,
        Lut::load().unwrap(),
    );
    let vg = Vg {
        model: m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: by_cost,
        in_slew_ps: None,
    };
    let out = vg
        .solve_recover(
            Source::Driver(driver(4.0, f64::INFINITY)),
            &shape,
            &rc.case.terms,
            &Extra::default(),
            &Recover {
                floor: rc.floor,
                r_min,
                quadratic,
                work_cap: None,
                q_res_ps: 0.0,
                c_res_ff: 0.0,
                max_sites,
                product_join: false,
                drv_min_ps,
            },
        )
        .unwrap();
    (out.sol.map(|s| (s.sites, s.q)), out.work)
}

fn same(a: Option<(u64, f64)>, b: Option<(u64, f64)>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.0 == y.0 && (x.1 - y.1).abs() < 1e-9,
        _ => false,
    }
}

#[test]
fn recover_finds_the_least_cost_at_or_above_the_floor() {
    let m = kink();
    let cs = rec_cases();
    let mut buffered = 0;
    for (i, c) in cs.iter().enumerate() {
        let (got, _) = solve_rec(&m, c, None, false, true);
        assert!(same(got, c.want), "case {i}: {got:?} vs {:?}", c.want);
        if c.want.is_some_and(|w| w.0 > 0) {
            buffered += 1;
        }
    }
    assert!(buffered >= 5, "only {buffered} cases need a buffer");
}

/// The mutation: dominance by capacitance and required time only drops a cheaper solution.
#[test]
fn a_dominance_without_the_cost_fails_the_brute_force() {
    let m = kink();
    let n = rec_cases()
        .iter()
        .filter(|c| !same(solve_rec(&m, c, None, false, false).0, c.want))
        .count();
    assert!(n > 0);
}

#[test]
fn the_sweep_equals_the_quadratic_keep() {
    let m = kink();
    for (i, c) in rec_cases().iter().enumerate() {
        let sweep = solve_rec(&m, c, None, false, true).0;
        let quad = solve_rec(&m, c, None, true, true).0;
        assert!(same(sweep, quad), "case {i}: {sweep:?} vs {quad:?}");
    }
}

#[test]
fn the_preslack_prune_keeps_the_optimum_with_a_nonlinear_table() {
    let m = kink();
    let bufs = rec_bufs();
    let r = Recover::r_min_of(&m, LibCellId::new(0), &bufs);
    assert_eq!(r, Some(0.3));
    for (i, c) in rec_cases().iter().enumerate() {
        let on = solve_rec(&m, c, r, false, true).0;
        assert!(same(on, c.want), "case {i}: {on:?} vs {:?}", c.want);
    }
}

/// The mutation: twice the true bound drops a solution that reaches the floor.
#[test]
fn twice_the_slope_bound_fails_the_brute_force() {
    let m = kink();
    let n = rec_cases()
        .iter()
        .filter(|c| !same(solve_rec(&m, c, Some(0.6), false, true).0, c.want))
        .count();
    assert!(n > 0);
}

#[test]
fn the_preslack_prune_removes_work() {
    let m = kink();
    let (mut off, mut on) = (0, 0);
    for c in &rec_cases() {
        off += solve_rec(&m, c, None, false, true).1;
        on += solve_rec(&m, c, Some(0.3), false, true).1;
    }
    assert!(on < off, "{on} vs {off}");
}

#[test]
fn a_model_with_wire_turns_the_prune_off() {
    let m = Lin {
        d0: vec![1.0],
        rc: (0.002, 0.001),
    };
    // The default of the trait: no slope.
    assert_eq!(m.min_load_slope(LibCellId::new(0)), None);
    assert_eq!(
        Recover::r_min_of(&m, LibCellId::new(0), &[buf(0, 2.0, 5.0, 100.0)]),
        None
    );
    // A model that gives a slope but has a wire: no bound either.
    let mut k = kink();
    assert_eq!(
        Recover::r_min_of(&k, LibCellId::new(0), &rec_bufs()),
        Some(0.3)
    );
    k.rc = (0.002, 0.001);
    assert_eq!(Recover::r_min_of(&k, LibCellId::new(0), &rec_bufs()), None);
}

#[test]
fn a_negative_slope_turns_the_prune_off() {
    let mut m = kink();
    m.report = Some(-0.1);
    assert_eq!(Recover::r_min_of(&m, LibCellId::new(0), &rec_bufs()), None);
    m.report = Some(0.0);
    assert_eq!(
        Recover::r_min_of(&m, LibCellId::new(0), &rec_bufs()),
        Some(0.0)
    );
}

/// Larger nets with a wire and three buffers: the sweep and the quadratic comparison give the
/// same least cost and required time at the root, at several floors.
#[test]
fn the_sweep_equals_the_quadratic_keep_on_large_nets_with_wire() {
    let m = Lin {
        d0: vec![3.0, 1.0, 2.0],
        rc: (0.002, 0.001),
    };
    let bufs = [
        buf(0, 2.0, 12.0, f64::INFINITY),
        buf(1, 3.0, 24.0, f64::INFINITY),
        buf(2, 4.0, 20.0, 40.0),
    ];
    let widths = [2_u32, 3, 4];
    let mut bufs = bufs;
    for (b, w) in bufs.iter_mut().zip(widths) {
        b.width_sites = w;
    }
    let lut = Lut::load().unwrap();
    let mut r = Rng(5);
    let mut compared = 0;
    for _ in 0..12 {
        let n = 8 + r.next(4) as u32;
        let terms: Vec<Term> = (0..n)
            .map(|i| {
                term(
                    i,
                    r.next(12_000) as i32,
                    r.next(12_000) as i32,
                    1.0 + r.next(3) as f64,
                    r.next(60) as f64,
                )
            })
            .collect();
        let k = knobs(true, 2000);
        let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
        let vg = Vg {
            model: &m,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: true,
            in_slew_ps: None,
        };
        let src = Source::Driver(driver(30.0, f64::INFINITY));
        let Some(best) = vg
            .solve(src, &shape, &terms, &Extra::default())
            .unwrap()
            .sol
        else {
            continue;
        };
        for slack in [0.0, 5.0, 20.0, 80.0] {
            let go = |quadratic| {
                vg.solve_recover(
                    src,
                    &shape,
                    &terms,
                    &Extra::default(),
                    &Recover {
                        floor: best.q - slack,
                        r_min: None,
                        quadratic,
                        work_cap: None,
                        q_res_ps: 0.0,
                        c_res_ff: 0.0,
                        max_sites: None,
                        product_join: false,
                        drv_min_ps: 0.0,
                    },
                )
                .unwrap()
                .sol
                .map(|s| (s.sites, s.q))
            };
            let (a, b) = (go(false), go(true));
            assert!(same(a, b), "slack {slack}: {a:?} vs {b:?}");
            compared += 1;
        }
    }
    assert!(compared >= 24);
}

/// A net with no limit that a pin capacitance or a fanout can reach, so the join of recover mode
/// takes the frontier merge: the same least cost and required time as the product of the two
/// sets, with less work.
#[test]
fn a_frontier_join_equals_the_full_product_on_random_sets() {
    let m = Lin {
        d0: vec![3.0, 1.0, 2.0],
        rc: (0.002, 0.001),
    };
    let mut bufs = [
        buf(0, 2.0, 1.0e6, f64::INFINITY),
        buf(1, 3.0, 1.0e6, f64::INFINITY),
        buf(2, 4.0, 1.0e6, f64::INFINITY),
    ];
    for (b, w) in bufs.iter_mut().zip([2_u32, 3, 4]) {
        b.width_sites = w;
    }
    let lut = Lut::load().unwrap();
    let mut r = Rng(20_251_121);
    let (mut compared, mut less_work) = (0, 0);
    for _ in 0..16 {
        let n = 6 + r.next(5) as u32;
        let terms: Vec<Term> = (0..n)
            .map(|i| {
                term(
                    i,
                    r.next(12_000) as i32,
                    r.next(12_000) as i32,
                    1.0 + r.next(3) as f64,
                    r.next(60) as f64,
                )
            })
            .collect();
        let k = knobs(true, 2000);
        let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
        let vg = Vg {
            model: &m,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: true,
            in_slew_ps: None,
        };
        let src = Source::Driver(driver(1.0e6, f64::INFINITY));
        let Some(best) = vg
            .solve(src, &shape, &terms, &Extra::default())
            .unwrap()
            .sol
        else {
            continue;
        };
        for slack in [0.0, 5.0, 20.0, 80.0] {
            let go = |product_join| {
                let o = vg
                    .solve_recover(
                        src,
                        &shape,
                        &terms,
                        &Extra::default(),
                        &Recover {
                            floor: best.q - slack,
                            r_min: None,
                            quadratic: false,
                            work_cap: None,
                            q_res_ps: 0.0,
                            c_res_ff: 0.0,
                            max_sites: None,
                            product_join,
                            drv_min_ps: 0.0,
                        },
                    )
                    .unwrap();
                (o.sol.map(|s| (s.sites, s.q)), o.work)
            };
            let ((a, wa), (b, wb)) = (go(false), go(true));
            assert!(same(a, b), "slack {slack}: {a:?} vs {b:?}");
            assert!(wa <= wb, "the frontier does more work: {wa} vs {wb}");
            less_work += usize::from(wa < wb);
            compared += 1;
        }
    }
    assert!(compared >= 32);
    // The frontier merge is in use: it saves work on most nets.
    assert!(less_work * 2 >= compared, "{less_work} of {compared}");
}

/// A run past its work cap gives up with no solution (the caller then keeps the timing tree or
/// the old one); with no cap the same run finds one.
#[test]
fn a_run_past_its_work_cap_gives_no_solution() {
    let m = Lin {
        d0: vec![3.0, 1.0, 2.0],
        rc: (0.002, 0.001),
    };
    let mut bufs = [
        buf(0, 2.0, 1.0e6, f64::INFINITY),
        buf(1, 3.0, 1.0e6, f64::INFINITY),
    ];
    for (b, w) in bufs.iter_mut().zip([2_u32, 3]) {
        b.width_sites = w;
    }
    let terms: Vec<Term> = (0..8)
        .map(|i| {
            term(
                i,
                (i as i32) * 1500,
                ((i as i32) * 700) % 5000,
                2.0,
                10.0 * f64::from(i),
            )
        })
        .collect();
    let k = knobs(true, 2000);
    let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, Lut::load().unwrap());
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
        in_slew_ps: None,
    };
    let src = Source::Driver(driver(1.0e6, f64::INFINITY));
    let best = vg
        .solve(src, &shape, &terms, &Extra::default())
        .unwrap()
        .sol
        .unwrap();
    let go = |cap| {
        vg.solve_recover(
            src,
            &shape,
            &terms,
            &Extra::default(),
            &Recover {
                floor: best.q - 30.0,
                r_min: None,
                quadratic: false,
                work_cap: cap,
                q_res_ps: 0.0,
                c_res_ff: 0.0,
                max_sites: None,
                product_join: false,
                drv_min_ps: 0.0,
            },
        )
        .unwrap()
    };
    let free = go(None);
    assert!(free.sol.is_some() && free.work > 10);
    let capped = go(Some(5));
    assert!(capped.sol.is_none(), "{:?}", capped.work);
    assert!(capped.work > 5);
    assert!(capped.work < free.work, "the run stops at the cap");
}

/// A model that counts the stages of buffers it is asked for.
struct Counting<'a> {
    inner: &'a Kink,
    buffer_stages: std::sync::atomic::AtomicU64,
}

impl StageModel for Counting<'_> {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        // Not counted: the probe of the least delay of a buffer (one pin of no capacitance at
        // its output) and the stage of the first buffer of the list over the open part, which
        // the program asks for at every candidate to set the required time there (its own
        // closing reuses it).
        let probe = matches!(sinks, [s] if s.cap_ff == 0.0 && s.at == at);
        if !probe && cell.raw() != 0 {
            self.buffer_stages
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        self.inner.stage_detail(cell, at, sinks, in_slew_ps)
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.inner
            .driver_stage_detail(cell, out_pin, driver, at, sinks)
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.inner.wire_rc()
    }

    fn min_load_slope(&self, cell: LibCellId) -> Option<f64> {
        self.inner.min_load_slope(cell)
    }
}

/// The number of stages of buffers that a run with the width bound `max_sites` is asked for.
fn buffer_stages(m: &Kink, rc: &RecCase, max_sites: Option<u64>) -> u64 {
    let counting = Counting {
        inner: m,
        buffer_stages: std::sync::atomic::AtomicU64::new(0),
    };
    let _ = solve_rec_max(&counting, rc, None, false, true, max_sites, 0.0);
    counting
        .buffer_stages
        .load(std::sync::atomic::Ordering::Relaxed)
}

/// A solution above the width bound is not made, so its stage is not estimated: the answer is the
/// same and the stages asked for are fewer. The bound is the width of the optimum, as a caller
/// that knows a tree of that width gives it.
#[test]
fn the_width_bound_keeps_the_optimum_and_saves_the_stage_estimates() {
    let m = kink();
    let mut saved = 0;
    for (i, c) in rec_cases().iter().enumerate() {
        let Some(want) = c.want else { continue };
        let (bound, _) = solve_rec_max(&m, c, None, false, true, Some(want.0), 0.0);
        assert!(same(bound, c.want), "case {i}: {bound:?} vs {:?}", c.want);
        let (free_stages, bound_stages) = (
            buffer_stages(&m, c, None),
            buffer_stages(&m, c, Some(want.0)),
        );
        assert!(bound_stages <= free_stages, "case {i}");
        saved += usize::from(bound_stages < free_stages);
    }
    assert!(saved >= 3, "the bound saved stages in only {saved} cases");
}

/// With the bound at 0 no buffer is tried: no stage of a buffer is estimated beyond the stage of
/// the first buffer that sets the required time at a candidate.
#[test]
fn a_zero_width_bound_estimates_no_buffer_stage() {
    let m = kink();
    let mut asked = 0;
    for (i, c) in rec_cases().iter().enumerate() {
        assert_eq!(buffer_stages(&m, c, Some(0)), 0, "case {i}");
        asked += usize::from(buffer_stages(&m, c, None) > 0);
    }
    assert!(
        asked >= 5,
        "the free run asked for stages in only {asked} cases"
    );
}

/// The driver stage over the least pin of the net bounds from below the delay the driver adds at
/// the entry, so a partial solution that the driver delay takes under the floor is not kept: the
/// answer is the same and the work is smaller.
#[test]
fn the_driver_delay_bound_keeps_the_optimum_and_saves_work() {
    let mut m = kink();
    m.drv += 40.0;
    let bufs = rec_bufs();
    let pin = bufs.iter().map(|b| b.in_cap_ff).fold(1.5, f64::min);
    let drv_min = m.delay(m.drv, pin);
    assert!(drv_min > 40.0, "{drv_min}");
    let mut saved = 0;
    let mut feasible = 0;
    for (i, c) in rec_cases().iter().enumerate() {
        // The floor moves with the driver delay the cases did not have.
        let c = RecCase {
            case: Case {
                terms: c.case.terms.clone(),
                step: c.case.step,
            },
            floor: c.floor - 40.0,
            want: None,
        };
        let (free, free_work) = solve_rec(&m, &c, None, false, true);
        let (got, work) = solve_rec_max(&m, &c, None, false, true, None, drv_min);
        assert!(same(got, free), "case {i}: {got:?} vs {free:?}");
        assert!(work <= free_work, "case {i}: {work} > {free_work}");
        feasible += usize::from(free.is_some());
        saved += usize::from(work < free_work);
    }
    assert!(feasible >= 5, "only {feasible} cases have an answer");
    assert!(saved >= 3, "the bound saved work in only {saved} cases");
}

/// A buffer whose least delay (over no load) and the least delay of the driver take a solution
/// under the floor is not tried on it: besides the probes of the least delays and the stage of
/// the first buffer over the open part that sets the required time at a candidate, the model is
/// asked for no buffer stage.
#[test]
fn a_buffer_that_its_least_delay_takes_under_the_floor_is_not_tried() {
    let mut m = kink();
    m.drv = 10.0;
    let bufs = rec_bufs();
    let terms = vec![term(0, 1000, 0, 1.5, 100.0)];
    let k = knobs(false, 500);
    let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, Lut::load().unwrap());
    let drv_min = m.delay(m.drv, 1.5);
    let run = |floor: f64| -> (u64, Option<u64>) {
        let counting = Counting {
            inner: &m,
            buffer_stages: std::sync::atomic::AtomicU64::new(0),
        };
        let vg = Vg {
            model: &counting,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: true,
            in_slew_ps: None,
        };
        let out = vg
            .solve_recover(
                Source::Driver(driver(4.0, f64::INFINITY)),
                &shape,
                &terms,
                &Extra::default(),
                &Recover {
                    floor,
                    r_min: None,
                    quadratic: false,
                    work_cap: None,
                    q_res_ps: 0.0,
                    c_res_ff: 0.0,
                    max_sites: None,
                    product_join: false,
                    drv_min_ps: drv_min,
                },
            )
            .unwrap();
        (
            counting
                .buffer_stages
                .load(std::sync::atomic::Ordering::Relaxed),
            out.sol.map(|s| s.sites),
        )
    };
    // The leaf gives 100 less the driver delay of 10.45 at the floor 89: a buffer of the least
    // delay 1 or 3 takes it under.
    let (stages, sites) = run(89.0);
    assert_eq!((stages, sites), (0, Some(0)));
    // At the floor 88 the buffer of the least delay 1 may be tried.
    assert!(run(88.0).0 > 0);
}

/// A model that counts the stages of the buffer at input slew 0 (the second stage of a closed
/// solution, which gives the secant of its required time) (the other stages are not counted).
struct SlewCount<'a> {
    inner: &'a Lin,
    zero: std::sync::atomic::AtomicU64,
}

impl StageModel for SlewCount<'_> {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        if in_slew_ps == 0.0 {
            self.zero.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        self.inner.stage_detail(cell, at, sinks, in_slew_ps)
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.inner
            .driver_stage_detail(cell, out_pin, driver, at, sinks)
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.inner.wire_rc()
    }
}

/// In mode `full` the prune reads neither the secant nor the required time at the slew 0, so the
/// stage at the slew 0 is made for the solutions that survive the prune only: with every buffer
/// feasible, at most half as many as the stages the run closes (the work; every solution made
/// has the stage when it is asked for before the prune: more than half of the work).
#[test]
fn the_stage_at_the_slew_0_is_made_for_the_solutions_that_survive_the_prune() {
    let m = Lin {
        d0: vec![3.0, 1.0],
        rc: (0.0, 0.0),
    };
    let bufs = [
        buf(0, 2.0, 100.0, f64::INFINITY),
        buf(1, 3.0, 100.0, f64::INFINITY),
    ];
    let lut = Lut::load().unwrap();
    for case in cases() {
        let terms: Vec<Term> = case
            .terms
            .iter()
            .enumerate()
            .map(|(i, t)| Term {
                q_ps: 50.0 + 20.0 * i as f64,
                ..t.clone()
            })
            .collect();
        let k = knobs(true, case.step);
        let shape = Shape::new(Point { x: 0, y: 0 }, &terms, &k, lut);
        let d = driver(100.0, f64::INFINITY);
        let counting = SlewCount {
            inner: &m,
            zero: std::sync::atomic::AtomicU64::new(0),
        };
        let vg = Vg {
            model: &counting,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: false,
            in_slew_ps: Some(20.0),
        };
        let out = vg
            .solve(Source::Driver(d), &shape, &terms, &Extra::default())
            .unwrap();
        let zero = counting.zero.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            2 * zero <= out.work,
            "{zero} stages at the slew 0 for {} closed",
            out.work
        );
    }
}

/// A ranking model: its stage on a shared wire over-estimates the slew (as the closed-form sink
/// rule does), and with `exact` it gives the estimate of the full rule for the limits.
struct Ranked {
    inner: Lin,
    exact: bool,
    bound: f64,
    asked: std::sync::atomic::AtomicU64,
}

impl StageModel for Ranked {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let d = self.inner.stage_detail(cell, at, sinks, in_slew_ps)?;
        Ok(StageDetail::uniform(
            d.load_ff[0],
            d.delay_ps[0],
            3.0 * d.out_slew_ps[0],
            sinks.len(),
        ))
    }

    fn stage_exact_est(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<Option<sc_buffer::StageEst>, Diagnostic> {
        if !self.exact {
            return Ok(None);
        }
        self.asked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Some(
            self.inner.stage_detail(cell, at, sinks, in_slew_ps)?.est(),
        ))
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.inner
            .driver_stage_detail(cell, out_pin, driver, at, sinks)
    }

    fn rank_over_estimate(&self) -> f64 {
        self.bound
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.inner.wire_rc()
    }
}

/// The cost that the program reaches on `case` with a model that over-estimates the slew of its
/// stages, with and without the estimate of the full rule for the limits, and the number of
/// stages for which it was asked.
fn ranked_run(case: &Case, exact: bool, bound: f64) -> (Option<f64>, u64) {
    let m = Ranked {
        inner: Lin {
            d0: vec![3.0, 1.0],
            rc: (0.0, 0.0),
        },
        exact,
        bound,
        asked: std::sync::atomic::AtomicU64::new(0),
    };
    let bufs = [buf(0, 2.0, 3.0, 4.0), buf(1, 3.0, 5.0, 6.0)];
    let k = knobs(false, case.step);
    let lut = Lut::load().unwrap();
    let shape = Shape::new(Point { x: 0, y: 0 }, &case.terms, &k, lut);
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
        in_slew_ps: None,
    };
    let cost = vg
        .solve(
            Source::Driver(driver(2.0, f64::INFINITY)),
            &shape,
            &case.terms,
            &Extra::default(),
        )
        .unwrap()
        .sol
        .map(|s| s.cost);
    (cost, m.asked.load(std::sync::atomic::Ordering::Relaxed))
}

/// The limits are the full rule's: a ranking that over-estimates the slew puts stages over the
/// limit that the full rule lets pass, and the estimate of the full rule takes the limit back.
#[test]
fn the_exact_estimate_decides_the_limits_where_the_ranking_over_estimates() {
    let (mut exact_better, mut saved) = (0, 0);
    for (i, c) in cases().iter().enumerate() {
        let full = {
            let m = Lin {
                d0: vec![3.0, 1.0],
                rc: (0.0, 0.0),
            };
            let bufs = [buf(0, 2.0, 3.0, 4.0), buf(1, 3.0, 5.0, 6.0)];
            let k = knobs(false, c.step);
            let shape = Shape::new(Point { x: 0, y: 0 }, &c.terms, &k, Lut::load().unwrap());
            Vg {
                model: &m,
                buffers: &bufs,
                knobs: &k,
                prune_by_cost: true,
                in_slew_ps: None,
            }
            .solve(
                Source::Driver(driver(2.0, f64::INFINITY)),
                &shape,
                &c.terms,
                &Extra::default(),
            )
            .unwrap()
            .sol
            .map(|s| s.cost)
        };
        let ((with, asked), (without, _)) = (
            ranked_run(c, true, f64::INFINITY),
            ranked_run(c, false, f64::INFINITY),
        );
        assert_eq!(with, full, "case {i}");
        // A bound at 1.05 times the limit: the stages that the ranking puts further over are not
        // asked for, and the answer is then at most as good as the one that asks for all.
        let (bounded, bounded_asked) = ranked_run(c, true, 1.05);
        assert!(bounded_asked <= asked, "case {i}");
        assert!(
            bounded.is_none_or(|b| full.is_some_and(|f| b >= f)),
            "case {i}"
        );
        saved += usize::from(bounded_asked < asked);
        if without.is_none_or(|w| full.is_some_and(|f| w > f)) {
            exact_better += 1;
        }
    }
    assert!(
        saved >= 3,
        "the bound saved the full rule in only {saved} cases"
    );
    assert!(
        exact_better >= 3,
        "the over-estimate cost only {exact_better} cases"
    );
}
