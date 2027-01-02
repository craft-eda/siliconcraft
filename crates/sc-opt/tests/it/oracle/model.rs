//! The shared parts of the oracle cases: a stage model from the fitted delays of the sky130
//! buffers, random nets from a fixed seed, and the exhaustive search over the buffer slots of
//! the grid of the dynamic program.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    dead_code,
    reason = "test code"
)]

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use craft_db::library::{Fit, SlewFit};
use sc_buffer::tree::{BufStage, Load, RootStage, StageTree, TreeEval, TreeSink, evaluate};
use sc_buffer::vg::Shape;
use sc_buffer::{
    BufferCell, BuildKnobs, DriverIn, SinkWire, Src, StageDetail, StageModel, StageSink, Term,
};
use sc_steiner::{Lut, SteinerKnobs};

/// The sky130 buffers of the model, by the raw id of their `LibCellId` here (a model index, not a
/// library id).
pub const CELLS: [&str; 4] = ["buf_1", "buf_2", "buf_4", "buf_8"];

/// The input slew of the driver and of the trees the dynamic program times, in ps.
pub const SLEW_PS: f64 = 20.0;

struct Edge {
    delay: Fit,
    slew: SlewFit,
}

struct Cell {
    cin: f64,
    max_cap: f64,
    area: f64,
    edge: [Edge; 2],
}

/// A stage whose delay is the fitted plane of the sky130 buffer (`a + b h + c s + e ln s`, gain
/// `h` = load over the input capacitance) and whose wire is a star from the start of the stage
/// (the Elmore delay of each sink's own segment), the unit RC of a mid metal layer.
pub struct Sky {
    cells: Vec<Cell>,
    /// kOhm per dbu.
    pub rw: f64,
    /// fF per dbu.
    pub cw: f64,
}

impl Sky {
    #[must_use]
    pub fn new() -> Sky {
        let libs = sc_opt::rewrite::fixtures::sky130();
        let cells = CELLS
            .iter()
            .map(|n| {
                let id = libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
                let m = libs.master(id);
                let pin = |name: &str| m.pins.iter().find(|p| p.name == name).unwrap();
                let fit = m.arcs.iter().find_map(|a| a.fit.clone()).unwrap();
                let edge = |f: &Option<Fit>, s: &Option<SlewFit>| Edge {
                    delay: f.clone().unwrap(),
                    slew: s.clone().unwrap(),
                };
                Cell {
                    cin: pin("A").cap_ff,
                    max_cap: pin("X").max_cap_ff.unwrap(),
                    area: m.area_um2.unwrap(),
                    edge: [
                        edge(&fit.rise, &fit.rise_slew),
                        edge(&fit.fall, &fit.fall_slew),
                    ],
                }
            })
            .collect();
        Sky {
            cells,
            rw: 9.0e-7,
            cw: 2.0e-4,
        }
    }

    /// The buffer cells of the model, from the ones in `pick` (model indices).
    #[must_use]
    pub fn buffers(&self, pick: &[usize]) -> Vec<BufferCell> {
        pick.iter()
            .map(|&i| {
                let c = &self.cells[i];
                BufferCell {
                    cell: LibCellId::new(i as u32),
                    name: CELLS[i].to_owned(),
                    area_um2: c.area,
                    in_cap_ff: c.cin,
                    in_fanout: 1.0,
                    in_max_trans: f64::INFINITY,
                    out_max_cap: c.max_cap,
                    out_max_fanout: f64::INFINITY,
                    out_max_trans: f64::INFINITY,
                    in_off: Point { x: 0, y: 0 },
                    out_off: Point { x: 0, y: 0 },
                    width_sites: (c.area / 1.2512).round() as u32,
                }
            })
            .collect()
    }

    /// The input capacitance of a model cell in fF.
    #[must_use]
    pub fn cin(&self, cell: LibCellId) -> f64 {
        self.cells[cell.raw() as usize].cin
    }

    fn detail(&self, cell: LibCellId, at: Point, sinks: &[StageSink], slew: f64) -> StageDetail {
        let c = &self.cells[cell.raw() as usize];
        let load: f64 = sinks
            .iter()
            .map(|s| s.cap_ff + self.cw * len(at, s.at))
            .sum();
        let h = load / c.cin;
        let mut out = StageDetail {
            load_ff: [load; 2],
            delay_ps: [0.0; 2],
            out_slew_ps: [0.0; 2],
            sink: [Vec::new(), Vec::new()],
        };
        for e in 0..2 {
            out.delay_ps[e] = c.edge[e].delay.delay_ps(h, slew);
            out.out_slew_ps[e] = c.edge[e].slew.slew_ps(h, slew);
            out.sink[e] = sinks
                .iter()
                .map(|s| {
                    let l = len(at, s.at);
                    let w = self.rw * l * (self.cw * l / 2.0 + s.cap_ff);
                    SinkWire {
                        delay_ps: w,
                        slew_ps: out.out_slew_ps[e] + 2.0 * w,
                    }
                })
                .collect();
        }
        out
    }
}

fn len(a: Point, b: Point) -> f64 {
    f64::from((a.x - b.x).abs() + (a.y - b.y).abs())
}

impl StageModel for Sky {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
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
        Ok(self.detail(cell, at, sinks, SLEW_PS))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (self.rw, self.cw)
    }
}

/// The splitmix64 generator of `craft-testdata` style: one state word, one output per step.
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    /// A number in `[lo, hi)`.
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * ((self.next_u64() >> 11) as f64 / (1u64 << 53) as f64)
    }
}

/// The knobs of the timing dynamic program on a grid of `step` dbu.
#[must_use]
pub fn knobs(step: i64) -> BuildKnobs {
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
        punch: false,
        curve_terms: 8192,
        step_dbu: step,
        segments: 0,
    }
}

/// The driver: a model cell (a buffer size), no limit of its own.
#[must_use]
pub fn driver(cell: usize) -> DriverIn {
    DriverIn {
        cell: LibCellId::new(cell as u32),
        out_pin: 0,
        pin: 0,
        max_trans: f64::INFINITY,
        max_cap: f64::INFINITY,
        max_fanout: f64::INFINITY,
    }
}

/// The driver sits at the origin.
pub const ENTRY: Point = Point { x: 0, y: 0 };

/// A net of `n` sinks in a 300 um box (1000 dbu per um): pin capacitance 1.5 to 6 fF and a
/// required time 0 to 200 ps.
#[must_use]
pub fn random_net(r: &mut Rng, n: usize) -> Vec<Term> {
    (0..n)
        .map(|i| Term {
            src: Src::Buf(i as u32),
            at: Point {
                x: r.below(300_000) as i32,
                y: r.below(300_000) as i32,
            },
            cap_ff: r.range(1.5, 6.0),
            fanout: 1.0,
            max_trans: f64::INFINITY,
            q_ps: r.range(0.0, 200.0),
            timed: true,
            pts: None,
        })
        .collect()
}

/// One place for a buffer on the grid of a shape.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    /// The node of the shape: the edge above it, or the node itself.
    pub node: u32,
    /// The place.
    pub at: Point,
    /// The node itself (a Steiner point or the root), else a point inside the edge above it.
    pub on_node: bool,
}

/// The slots of a shape, children first within an edge.
#[must_use]
pub fn slots(shape: &Shape, step: i64) -> Vec<Slot> {
    let mut v = Vec::new();
    for n in 0..shape.nodes.len() as u32 {
        for (p, _) in shape.interior(n, step) {
            v.push(Slot {
                node: n,
                at: p,
                on_node: false,
            });
        }
        if n == 0 || shape.is_steiner(n) {
            v.push(Slot {
                node: n,
                at: shape.nodes[n as usize],
                on_node: true,
            });
        }
    }
    v
}

/// The tree of stages for an assignment: `assign[k]` is 0 for no buffer at slot `k`, else
/// `1 + index` into `bufs`.
#[must_use]
pub fn tree_of(
    shape: &Shape,
    terms: &[Term],
    bufs: &[BufferCell],
    sl: &[Slot],
    assign: &[usize],
    driver_cell: LibCellId,
) -> StageTree {
    let mut stages = Vec::new();
    let sinks = collect(shape, terms, bufs, sl, assign, 0, &mut stages);
    StageTree {
        root: RootStage {
            cell: driver_cell,
            out_pin: 0,
            driver: 0,
            port: None,
            at: ENTRY,
            sinks,
        },
        bufs: stages,
    }
}

fn buffer_at(
    bufs: &[BufferCell],
    which: usize,
    at: Point,
    below: Vec<TreeSink>,
    stages: &mut Vec<BufStage>,
) -> Vec<TreeSink> {
    let b = &bufs[which - 1];
    let j = stages.len() as u32;
    stages.push(BufStage {
        cell: b.cell,
        out_at: at,
        sites: b.width_sites,
        sinks: below,
    });
    vec![TreeSink {
        at,
        cap_ff: b.in_cap_ff,
        load: Load::Buf(j),
    }]
}

fn collect(
    shape: &Shape,
    terms: &[Term],
    bufs: &[BufferCell],
    sl: &[Slot],
    assign: &[usize],
    v: u32,
    stages: &mut Vec<BufStage>,
) -> Vec<TreeSink> {
    let vi = v as usize;
    let mut acc = Vec::new();
    if (1..=shape.n).contains(&vi) {
        let t = &terms[vi - 1];
        acc.push(TreeSink {
            at: t.at,
            cap_ff: t.cap_ff,
            load: Load::Leaf { q_ps: t.q_ps },
        });
    }
    for &c in &shape.children[vi] {
        let mut o = collect(shape, terms, bufs, sl, assign, c, stages);
        for (k, s) in sl.iter().enumerate() {
            if s.node == c && !s.on_node && assign[k] > 0 {
                o = buffer_at(bufs, assign[k], s.at, o, stages);
            }
        }
        acc.extend(o);
    }
    for (k, s) in sl.iter().enumerate() {
        if s.node == v && s.on_node && assign[k] > 0 {
            acc = buffer_at(bufs, assign[k], s.at, acc, stages);
        }
    }
    acc
}

/// The result of the exhaustive search.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Best {
    /// The largest required time at the driver input.
    pub q: f64,
    /// The least width in sites among the assignments at `q` (to 1e-9).
    pub sites_at_q: u64,
    /// The assignments tried.
    pub tried: u64,
}

/// Every assignment of the buffers to the slots, each judged by `evaluate`; `visit` sees each
/// evaluation with its assignment's width.
pub fn exhaust(
    m: &dyn StageModel,
    shape: &Shape,
    terms: &[Term],
    bufs: &[BufferCell],
    sl: &[Slot],
    driver_cell: LibCellId,
    mut visit: impl FnMut(&TreeEval, &StageTree),
) {
    let nb = bufs.len() + 1;
    let total = nb.pow(sl.len() as u32);
    for code in 0..total {
        let mut c = code;
        let assign: Vec<usize> = (0..sl.len())
            .map(|_| {
                let a = c % nb;
                c /= nb;
                a
            })
            .collect();
        let t = tree_of(shape, terms, bufs, sl, &assign, driver_cell);
        visit(&evaluate(m, &t).unwrap(), &t);
    }
}

/// The best required time and the least width at it.
#[must_use]
pub fn best_of(
    m: &dyn StageModel,
    shape: &Shape,
    terms: &[Term],
    bufs: &[BufferCell],
    sl: &[Slot],
    driver_cell: LibCellId,
) -> Best {
    let mut all: Vec<(f64, u64)> = Vec::new();
    exhaust(m, shape, terms, bufs, sl, driver_cell, |e, _| {
        all.push((e.q_root, e.area_sites));
    });
    let q = all.iter().map(|a| a.0).fold(f64::NEG_INFINITY, f64::max);
    let sites_at_q = all
        .iter()
        .filter(|a| (a.0 - q).abs() < 1e-9)
        .map(|a| a.1)
        .min()
        .unwrap();
    Best {
        q,
        sites_at_q,
        tried: all.len() as u64,
    }
}

/// The least width among assignments with a required time of at least `floor`.
#[must_use]
pub fn least_sites_at(
    m: &dyn StageModel,
    shape: &Shape,
    terms: &[Term],
    bufs: &[BufferCell],
    sl: &[Slot],
    driver_cell: LibCellId,
    floor: f64,
) -> Option<u64> {
    let mut best: Option<u64> = None;
    exhaust(m, shape, terms, bufs, sl, driver_cell, |e, _| {
        if e.q_root >= floor && best.is_none_or(|b| e.area_sites < b) {
            best = Some(e.area_sites);
        }
    });
    best
}

/// A net of the bench: its sinks, the grid and the buffers the search may use.
pub struct Net {
    pub terms: Vec<Term>,
    pub step: i64,
    /// Model indices of the buffers.
    pub pick: Vec<usize>,
    pub slots: usize,
}

/// The nets of the bench: for each sink count in `sizes`, `per` nets from the seed; each gets the
/// finest grid whose search stays within about 20 000 trees (three buffers on up to 6 slots,
/// else one buffer on up to 14).
#[must_use]
pub fn bench_nets(seed: u64, sizes: &[usize], per: usize) -> Vec<Net> {
    let lut = Lut::load().unwrap();
    let mut r = Rng(seed);
    let mut out = Vec::new();
    for &n in sizes {
        let mut got = 0;
        while got < per {
            let terms = random_net(&mut r, n);
            for step in [60_000_i64, 90_000, 130_000, 200_000, 400_000] {
                let shape = Shape::new(ENTRY, &terms, &knobs(step), lut);
                let k = slots(&shape, step).len();
                let pick = if k <= 6 {
                    vec![0, 1, 2]
                } else if k <= 14 {
                    vec![1]
                } else {
                    continue;
                };
                if k >= 2 {
                    out.push(Net {
                        terms: terms.clone(),
                        step,
                        pick,
                        slots: k,
                    });
                    got += 1;
                }
                break;
            }
        }
    }
    out
}
