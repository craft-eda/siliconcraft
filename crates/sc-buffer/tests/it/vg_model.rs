//! The required time the dynamic program gives its tree is the required time that
//! `tree::evaluate` gives the same tree: a hand case and random small nets with a fixed seed.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::tree::{BufStage, Load, RootStage, StageTree, TreeSink, evaluate};
use sc_buffer::vg::{Extra, Node, Recover, Shape, Solution, Source, Vg};
use sc_buffer::{
    BufferCell, BuildKnobs, DriverIn, SinkWire, Src, StageDetail, StageModel, StageSink, Term,
};
use sc_steiner::{Lut, SteinerKnobs};

/// A stage whose wire is a star from the start of the stage: sink `k` at Manhattan length `L`
/// has the wire delay `rw L (cw L / 2 + cap)` (Elmore of its own segment) and the stage load is
/// the pins plus `cw` times the summed lengths. A buffer has the delay `d0 + 0.1 load + slew_k
/// in_slew` and the output slew `0.5 load`; the driver the delay `rd load`. The slew at a sink is
/// the output slew plus twice its wire delay.
///
/// The mutation `no_wire` gives every sink a wire delay of 0, which the dynamic program
/// must then see too (its own Elmore numbers would not).
struct Star {
    rw: f64,
    cw: f64,
    rd: f64,
    d0: f64,
    slew_k: f64,
    no_wire: bool,
    /// One wire result too few.
    short: bool,
}

fn len(a: Point, b: Point) -> f64 {
    f64::from((a.x - b.x).abs() + (a.y - b.y).abs())
}

impl Star {
    fn detail(&self, at: Point, sinks: &[StageSink], delay: impl Fn(f64) -> f64) -> StageDetail {
        let load: f64 = sinks
            .iter()
            .map(|s| s.cap_ff + self.cw * len(at, s.at))
            .sum();
        let out = 0.5 * load;
        let wires: Vec<SinkWire> = sinks
            .iter()
            .skip(usize::from(self.short))
            .map(|s| {
                let l = len(at, s.at);
                let w = if self.no_wire {
                    0.0
                } else {
                    self.rw * l * (self.cw * l / 2.0 + s.cap_ff)
                };
                SinkWire {
                    delay_ps: w,
                    slew_ps: out + 2.0 * w,
                }
            })
            .collect();
        let d = delay(load);
        StageDetail {
            load_ff: [load; 2],
            delay_ps: [d; 2],
            out_slew_ps: [out; 2],
            sink: [wires.clone(), wires],
        }
    }
}

impl StageModel for Star {
    fn stage_detail(
        &self,
        _cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        Ok(self.detail(at, sinks, |load| {
            self.d0 + 0.1 * load + self.slew_k * in_slew_ps
        }))
    }

    fn driver_stage_detail(
        &self,
        _cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        Ok(self.detail(at, sinks, |load| self.rd * load))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (self.rw, self.cw)
    }
}

fn star() -> Star {
    Star {
        rw: 0.001,
        cw: 0.001,
        rd: 0.2,
        d0: 1.0,
        slew_k: 0.0,
        no_wire: false,
        short: false,
    }
}

fn buf(id: u32, in_cap: f64) -> BufferCell {
    BufferCell {
        cell: LibCellId::new(id),
        name: format!("B{id}"),
        area_um2: 1.0 + f64::from(id),
        in_cap_ff: in_cap,
        in_fanout: 1.0,
        in_max_trans: f64::INFINITY,
        out_max_cap: 1e9,
        out_max_fanout: f64::INFINITY,
        out_max_trans: f64::INFINITY,
        in_off: Point { x: 0, y: 0 },
        out_off: Point { x: 0, y: 0 },
        width_sites: 1 + id,
    }
}

fn knobs(step: i64) -> BuildKnobs {
    BuildKnobs {
        share: 1.0,
        gain: 100.0,
        max_fanout: f64::INFINITY,
        logical: false,
        steiner: SteinerKnobs::new(12, 0.3),
        full: true,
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

const DRIVER: DriverIn = DriverIn {
    cell: LibCellId::new(100),
    out_pin: 0,
    pin: 0,
    max_trans: f64::INFINITY,
    max_cap: f64::INFINITY,
    max_fanout: f64::INFINITY,
};

/// The tree of stages of a solution, as `rebuffer` lowers it.
fn tree_of(sol: &Solution, terms: &[Term], bufs: &[BufferCell], entry: Point) -> StageTree {
    let mut root_sinks = Vec::new();
    let mut stages: Vec<BufStage> = Vec::new();
    let mut stack: Vec<(u32, Option<usize>)> = vec![(sol.root, None)];
    while let Some((n, dest)) = stack.pop() {
        let sink = match sol.arena[n as usize] {
            Node::Leaf(i) => {
                let t = &terms[i as usize];
                TreeSink {
                    at: t.at,
                    cap_ff: t.cap_ff,
                    load: Load::Leaf { q_ps: t.q_ps },
                }
            }
            Node::Join(a, b) => {
                stack.push((b, dest));
                stack.push((a, dest));
                continue;
            }
            Node::Buf { at, buf, child, .. } => {
                let c = &bufs[buf as usize];
                let j = stages.len();
                stages.push(BufStage {
                    cell: c.cell,
                    out_at: c.out_at(at),
                    sites: c.width_sites,
                    sinks: Vec::new(),
                });
                stack.push((child, Some(j)));
                TreeSink {
                    at: c.in_at(at),
                    cap_ff: c.in_cap_ff,
                    load: Load::Buf(j as u32),
                }
            }
        };
        match dest {
            None => root_sinks.push(sink),
            Some(d) => stages[d].sinks.push(sink),
        }
    }
    StageTree {
        root: RootStage {
            cell: DRIVER.cell,
            out_pin: 0,
            driver: 0,
            port: None,
            at: entry,
            sinks: root_sinks,
        },
        bufs: stages,
    }
}

/// The best solution of the timing pass and the required time `evaluate` gives its tree.
fn solve(m: &Star, bufs: &[BufferCell], terms: &[Term], step: i64) -> (Solution, f64) {
    let k = knobs(step);
    let entry = Point { x: 0, y: 0 };
    let shape = Shape::new(entry, terms, &k, Lut::load().unwrap());
    let vg = Vg {
        model: m,
        buffers: bufs,
        knobs: &k,
        prune_by_cost: true,
        in_slew_ps: Some(10.0),
    };
    let sol = vg
        .solve(Source::Driver(DRIVER), &shape, terms, &Extra::default())
        .unwrap()
        .sol
        .unwrap();
    let e = evaluate(m, &tree_of(&sol, terms, bufs, entry)).unwrap();
    (sol, e.q_root)
}

/// A model that gives a stage fewer wire results than it has sinks is `BUF0002`.
#[test]
fn a_stage_without_a_wire_result_per_sink_is_refused() {
    let m = Star {
        short: true,
        ..star()
    };
    let k = knobs(500);
    let terms = [term(0, 2000, 0, 1.0, 0.0), term(1, 0, 1000, 10.0, 1000.0)];
    let entry = Point { x: 0, y: 0 };
    let shape = Shape::new(entry, &terms, &k, Lut::load().unwrap());
    let bufs = [buf(0, 1.0)];
    let vg = Vg {
        model: &m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
        in_slew_ps: Some(10.0),
    };
    let e = vg
        .solve(Source::Driver(DRIVER), &shape, &terms, &Extra::default())
        .unwrap_err();
    assert_eq!(e.code().as_str(), "BUF0002", "{e:?}");
    assert!(
        e.message.contains("a stage of the dynamic program"),
        "{e:?}"
    );
}

/// The tolerance of the agreement in ps: the two computations add the same terms in a different
/// order.
const TOL_PS: f64 = 1e-9;

/// `S1` at (2000, 0), 1 fF, required 0; `S2` at (0, 1000), 10 fF, required 1000; candidates
/// every 500 units, one buffer (input 1 fF, delay `1 + 0.1 load`), driver `0.2 load`, wire 0.001
/// kOhm and 0.001 fF per unit.
///
/// - No buffer: load 1 + 10 + 3 = 14, driver 2.8; wire to `S1` 2 (1 + 1) = 4: q = -4 - 2.8 =
///   -6.8.
/// - A buffer at (0, 500) for `S2`: its stage has load 10.5 and delay 2.05, wire 0.5 (0.25 + 10)
///   = 5.125, `q_in` = 1000 - 5.125 - 2.05 = 992.825; the driver load 1 + 1 + 2.5 = 4.5, delay 0.9;
///   q = min(-4, 992.825 - 0.625) - 0.9 = -4.9.
/// - A buffer at the entry over both: load 14, delay 2.4, `q_in` = -4 - 2.4 = -6.4, driver delay
///   0.2: -6.6; with the buffer for `S2` too, -5.65.
///
/// The best is the buffer at (0, 500): -4.9 ps, and the evaluation of its tree says the same.
#[test]
fn a_buffer_on_the_slack_branch_by_hand() {
    let m = star();
    let bufs = [buf(0, 1.0)];
    let terms = [term(0, 2000, 0, 1.0, 0.0), term(1, 0, 1000, 10.0, 1000.0)];
    let (sol, eval) = solve(&m, &bufs, &terms, 500);
    assert_eq!(sol.buffers(), [(Point { x: 0, y: 500 }, 0)]);
    assert!((sol.q - -4.9).abs() < TOL_PS, "{}", sol.q);
    assert!((eval - sol.q).abs() < TOL_PS, "{eval} {}", sol.q);
}

/// With the wire delays of the model off the program must read them from the model as well: the
/// buffer at (0, 500) alone is now -0.9 ps (the driver at 4.5 fF and no wire), which a program
/// that times its closed stages with its own Elmore numbers scores -4.9, and the tree it finds
/// is at least as good and scored as the evaluation scores it.
#[test]
fn the_program_reads_the_wire_delays_of_the_model() {
    let m = Star {
        no_wire: true,
        ..star()
    };
    let bufs = [buf(0, 1.0)];
    let terms = [term(0, 2000, 0, 1.0, 0.0), term(1, 0, 1000, 10.0, 1000.0)];
    let (sol, eval) = solve(&m, &bufs, &terms, 500);
    assert!((eval - sol.q).abs() < TOL_PS, "{eval} {}", sol.q);
    assert!(sol.q >= -0.9 - TOL_PS, "{}", sol.q);
}

/// `SplitMix64`, a fixed-seed generator.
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

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Random nets of 1 to 6 sinks within 4000 units, caps 0.5 to 10 fF, required times 0 to 200
/// ps, two buffer sizes, a buffer delay that grows with its input slew (the program times a
/// buffer at 10 ps, the evaluation at the slew its parent stage gives it): the score of the
/// program equals the evaluation of its tree on every net.
#[test]
fn the_score_equals_the_evaluation_on_random_small_nets() {
    let mut rng = Rng(0x5EED_0001);
    let bufs = [buf(0, 1.0), buf(1, 2.5)];
    let mut buffered = 0;
    for _ in 0..300 {
        let m = Star {
            rd: 0.05 + 0.5 * rng.unit(),
            d0: 0.5 + 2.0 * rng.unit(),
            slew_k: 0.5 * rng.unit(),
            ..star()
        };
        let n = 1 + rng.below(6) as u32;
        let terms: Vec<Term> = (0..n)
            .map(|i| {
                term(
                    i,
                    rng.below(4000) as i32 - 2000,
                    rng.below(4000) as i32 - 2000,
                    0.5 + 9.5 * rng.unit(),
                    200.0 * rng.unit(),
                )
            })
            .collect();
        let (sol, eval) = solve(&m, &bufs, &terms, 500);
        buffered += usize::from(!sol.buffers().is_empty());
        assert!(
            (eval - sol.q).abs() < TOL_PS,
            "{terms:?}: program {} evaluation {eval}",
            sol.q
        );
    }
    // The nets exercise buffered trees, not only the bare net.
    assert!(buffered > 30, "{buffered}");
}

/// The recover mode at the floor of the timing tree on random nets like those above, with a
/// buffer delay that grows faster with the input slew: the cuts (the width bound of the timing
/// tree, the least delays of the driver and of a buffer) drop no answer, so the run with them
/// finds what the run without them finds, and a tree it finds meets the floor, is no wider than
/// the timing tree and is scored as the evaluation scores it. The cuts read the required time at
/// the input slew 0 of the open buffers; the least delay of a buffer taken at the fixed slew 10
/// instead drops the answer on 44 of the nets. Without any cut the prune of the program loses the
/// timing tree on 3 of the 300 nets (it ranks open parts by estimates of their wire delays).
#[test]
fn the_cuts_of_the_recovery_drop_no_answer_with_slews() {
    let mut rng = Rng(0x5EED_0002);
    let bufs = [buf(0, 1.0), buf(1, 2.5)];
    let k = knobs(500);
    let entry = Point { x: 0, y: 0 };
    let mut buffered = 0;
    let mut missed = 0;
    for _ in 0..300 {
        let m = Star {
            rd: 0.05 + 0.5 * rng.unit(),
            d0: 0.5 + 2.0 * rng.unit(),
            slew_k: 2.0 * rng.unit(),
            ..star()
        };
        let n = 1 + rng.below(6) as u32;
        let terms: Vec<Term> = (0..n)
            .map(|i| {
                term(
                    i,
                    rng.below(4000) as i32 - 2000,
                    rng.below(4000) as i32 - 2000,
                    0.5 + 9.5 * rng.unit(),
                    200.0 * rng.unit(),
                )
            })
            .collect();
        let (sol, _) = solve(&m, &bufs, &terms, 500);
        let sites: u64 = sol
            .buffers()
            .iter()
            .map(|&(_, b)| u64::from(bufs[b as usize].width_sites))
            .sum();
        buffered += usize::from(sites > 0);
        let shape = Shape::new(entry, &terms, &k, Lut::load().unwrap());
        let vg = Vg {
            model: &m,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: true,
            in_slew_ps: Some(10.0),
        };
        let pin = terms.iter().map(|t| t.cap_ff).fold(1.0, f64::min);
        let free = Recover {
            floor: sol.q,
            r_min: None,
            quadratic: false,
            work_cap: None,
            q_res_ps: 0.0,
            c_res_ff: 0.0,
            max_sites: None,
            product_join: false,
            drv_min_ps: 0.0,
        };
        let cut = Recover {
            max_sites: Some(sites),
            drv_min_ps: Recover::drv_min_of(&m, &DRIVER, entry, pin).unwrap(),
            ..free
        };
        let run = |r: &Recover| {
            vg.solve_recover(Source::Driver(DRIVER), &shape, &terms, &Extra::default(), r)
                .unwrap()
                .sol
        };
        let (a, b) = (run(&cut), run(&free));
        assert_eq!(
            a.as_ref().map(|s| (s.sites, s.q.to_bits())),
            b.as_ref().map(|s| (s.sites, s.q.to_bits())),
            "{terms:?}"
        );
        let Some(r) = a else {
            missed += 1;
            continue;
        };
        assert!(
            r.q >= sol.q && r.sites <= sites,
            "{terms:?}: {} {}",
            r.q,
            r.sites
        );
        let e = evaluate(&m, &tree_of(&r, &terms, &bufs, entry)).unwrap();
        assert!(
            (e.q_root - r.q).abs() < TOL_PS,
            "{terms:?}: {} {}",
            e.q_root,
            r.q
        );
    }
    assert!(buffered > 30, "{buffered}");
    assert!(missed <= 3, "{missed}");
}
