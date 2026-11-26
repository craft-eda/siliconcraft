//! The LUT cover: every cut of at most `k` leaves is one lookup table, and a cover is the least
//! number of tables, or the least number of levels and then the least number of tables.
//!
//! This is an objective on the cut store of the mapper engine (`engine/cuts.rs`), not a cell
//! library match: the candidates of a node are its kept cuts as the engine enumerates them, with
//! the price of one unit for each ([`Unit`], area flow of Manohararajah et al.) in `Size` mode
//! and the arrival ranking [`LutDepth`] (the label of a node is the least over its cuts of one
//! plus the greatest label of a leaf, the labelling of Cong and Ding 1994, here over the kept
//! priority cuts of Mishchenko et al. 2007 and so the best over those cuts, not the `FlowMap`
//! optimum) in `Depth` mode. The passes then follow Mishchenko, Cho, Chatterjee and Brayton
//! (ICCAD 2007) and the exact local area of Mishchenko, Chatterjee and Brayton (IEEE TCAD 2007,
//! `mishchenko07b` in the references):
//!
//! 1. a first choice per node: the least arrival (`Depth`) or the least area flow (`Size`);
//! 2. `flow_passes` passes of area flow, each node taking the cut of least flow among those whose
//!    arrival meets its required time (`Depth`; in `Size` there is no required time), the flow
//!    divided by the reference counts of the cover before;
//! 3. `exact_passes` passes of exact local area: a referenced node takes the cut whose
//!    reference cost (the tables that only it keeps alive, counted by dereferencing and
//!    referencing the cut) is least among the admissible ones.
//!
//! The required times come from the greatest label of the outputs, so the depth of `Depth` mode
//! is the least depth over the kept cuts and area recovery never lengthens it. The complement
//! of a leaf or of an output is free (a table absorbs it); a cut with no leaf (a constant) costs
//! no table and no level.
//!
//! Parallel: the cut enumeration is the engine's (waves, chunks by cost); the first choice and
//! the flow passes run by wave, a node of a wave reading only earlier waves, so the result is the
//! one of a serial walk at any thread count. Serial: the reference counts and required times
//! (one backward walk over the nodes, linear) and the exact passes, which are inherently ordered
//! by the reference counts of earlier choices; they grow with the design and cost about a
//! cut count of work per node, small next to the cut enumeration (measured in the EPFL bench).
//! Memory: the cut store, plus the leaf indices of the cuts (28 bytes per cut) and 28 bytes per
//! node, all sized by the module's own nodes.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "a cut has at most six leaves, a node has at most u16::MAX cuts and fewer than 2^32 nodes, and a, b, i, j, m, n are nodes, cuts and counts"
)]

use sc_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId};
use sc_kernel::{TASK_COST, map_range};

use super::cuts::{Cut, MAX_LEAVES, Unit};
use super::engine::body::{Body, Kind};
use super::engine::cuts::{Limits, Ranking, enumerate};

/// What the cover minimises first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LutMode {
    /// The number of tables; levels are whatever they come out as.
    Size,
    /// The number of levels (the least over the kept cuts), then the number of tables.
    Depth,
}

/// The knobs of a LUT cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LutOpts {
    /// The most inputs of a table, 2 to 6.
    pub k: u8,
    /// The priority cuts kept for each node.
    pub keep: u16,
    /// The passes of area flow after the first choice.
    pub flow_passes: u8,
    /// The passes of exact local area after them.
    pub exact_passes: u8,
}

impl Default for LutOpts {
    /// Six inputs and eight cuts per node, two passes of each kind (the schedule of the
    /// published mapper).
    fn default() -> Self {
        LutOpts {
            k: 6,
            keep: 8,
            flow_passes: 2,
            exact_passes: 2,
        }
    }
}

/// One table of a cover: the function of `root` over `leaves`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lut {
    /// The node the table computes (its true phase).
    pub root: NodeId,
    /// The inputs, ascending by node ID; input `i` is bit `i` of a row index.
    pub leaves: Vec<NodeId>,
    /// The truth table: bit `r` is the output for the row `r`.
    pub tt: u64,
}

/// A cover of the logic that the outputs of a module read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LutCover {
    /// The tables, in dependency order (a table after the tables of its leaves).
    pub luts: Vec<Lut>,
    /// The literals the cover implements: the driver of every output port bit, in port order.
    pub outputs: Vec<Lit>,
    /// The longest path of tables from a cut point to an output.
    pub levels: u32,
    /// The least levels over the kept cuts (the greatest label of an output); the cover has
    /// `levels` equal to it in `Depth` mode.
    pub label_depth: u32,
}

/// The arrival ranking of a LUT mapper: a cut is as late as its latest leaf plus one level.
pub(in crate::map) struct LutDepth;

impl Ranking for LutDepth {
    type Scratch = ();
    type Aux = i32;
    const BY_ARRIVAL: bool = true;

    fn scratch(&self) {}
    fn source(&self, _: usize, _: u32) -> i32 {
        0
    }
    fn area(&self, (): &mut (), _tt: u64, _k: usize) -> f64 {
        1.0
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        flow / uses
    }
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        (): &mut (),
        _: usize,
        c: &Cut,
        aux: &[i32],
        at: &A,
    ) -> i32 {
        if c.size() == 0 {
            return 0;
        }
        1 + c.leaves().iter().map(|l| aux[at(*l)]).max().unwrap_or(0)
    }
    fn settle(&self, (): &mut (), _: usize, best: Option<&Cut>) -> i32 {
        best.map_or(0, |c| c.arr)
    }
    fn area_slot(&self) -> bool {
        true
    }
}

/// A kept cut with its leaves as local indices.
#[derive(Clone, Copy)]
struct Cd {
    leaf: [u32; MAX_LEAVES],
    len: u8,
    tt: u64,
}

impl Cd {
    fn leaves(&self) -> &[u32] {
        &self.leaf[..usize::from(self.len)]
    }

    /// One table, or none for a constant.
    fn cost(&self) -> u32 {
        u32::from(self.len > 0)
    }
}

const INF: u32 = u32::MAX;

/// The state of the passes: dense by local index.
struct Net<'a> {
    body: &'a Body<'a>,
    cd: Vec<Vec<Cd>>,
    sel: Vec<u16>,
    arr: Vec<u32>,
    flow: Vec<f64>,
    refs: Vec<u32>,
    req: Vec<u32>,
    outs: Vec<usize>,
}

/// The best choice of a node: the key is compared in order, then the cut position.
#[derive(Clone, Copy)]
struct Pick {
    sel: u16,
    arr: u32,
    flow: f64,
}

impl Net<'_> {
    fn arrival(&self, c: &Cd) -> u32 {
        c.leaves()
            .iter()
            .map(|&l| self.arr[l as usize])
            .max()
            .map_or(0, |m| m + 1)
    }

    fn flow_of(&self, c: &Cd, est: &[f64]) -> f64 {
        let mut s = f64::from(c.cost());
        for &l in c.leaves() {
            s += self.flow[l as usize] / est[l as usize];
        }
        s
    }

    /// The choice of node `i` from the values of earlier waves. `by_arrival` ranks by arrival
    /// first (the first choice of `Depth`); else by flow among the cuts that meet `req`.
    fn pick(&self, i: usize, est: &[f64], by_arrival: bool, req: u32) -> Pick {
        use std::cmp::Ordering;
        // The order of two choices: the key of the mode, then fewer leaves (the position of the
        // cut breaks the rest, as the first of equals stays).
        let order = |a: &(Pick, u8), b: &(Pick, u8)| -> Ordering {
            let key = if by_arrival {
                a.0.arr.cmp(&b.0.arr).then(a.0.flow.total_cmp(&b.0.flow))
            } else {
                a.0.flow.total_cmp(&b.0.flow).then(a.0.arr.cmp(&b.0.arr))
            };
            key.then(a.1.cmp(&b.1))
        };
        let mut best: Option<(Pick, u8)> = None;
        let mut fastest: Option<(Pick, u8)> = None;
        for (j, c) in self.cd[i].iter().enumerate() {
            let p = (
                Pick {
                    sel: j as u16,
                    arr: self.arrival(c),
                    flow: self.flow_of(c, est),
                },
                c.len,
            );
            if p.0.arr <= req && best.as_ref().is_none_or(|q| order(&p, q).is_lt()) {
                best = Some(p);
            }
            if fastest
                .as_ref()
                .is_none_or(|q| p.0.arr.cmp(&q.0.arr).then(p.1.cmp(&q.1)).is_lt())
            {
                fastest = Some(p);
            }
        }
        // A node always has a cut that meets its required time; the fastest is the fallback.
        best.or(fastest).map_or(
            Pick {
                sel: 0,
                arr: 0,
                flow: 0.0,
            },
            |b| b.0,
        )
    }

    /// One forward pass in waves: every logic node takes its pick.
    fn forward(&mut self, est: &[f64], by_arrival: bool, constrained: bool) {
        let body = self.body;
        for w in 0..body.waves.len() {
            let wave = body.waves.wave(w);
            let picks: Vec<Option<Pick>> = {
                let me = &*self;
                map_range(wave.len(), |k| {
                    let i = wave[k] as usize;
                    (body.kind(i) != Kind::Source && !me.cd[i].is_empty()).then(|| {
                        let req = if constrained { me.req[i] } else { INF };
                        me.pick(i, est, by_arrival, req)
                    })
                })
            };
            for (k, p) in picks.into_iter().enumerate() {
                if let Some(p) = p {
                    let i = wave[k] as usize;
                    self.sel[i] = p.sel;
                    self.arr[i] = p.arr;
                    self.flow[i] = p.flow;
                }
            }
        }
    }

    /// Fresh reference counts and required times from the selection: one backward walk.
    /// `depth` is the required time of every output, `INF` for none.
    fn refresh(&mut self, depth: u32) {
        let n = self.body.len();
        self.refs.iter_mut().for_each(|r| *r = 0);
        self.req.iter_mut().for_each(|r| *r = INF);
        for &o in &self.outs {
            self.refs[o] += 1;
            self.req[o] = depth;
        }
        let order = self.body.waves.all();
        for &v in order.iter().rev() {
            let i = v as usize;
            if self.refs[i] == 0 || self.body.kind(i) == Kind::Source || self.cd[i].is_empty() {
                continue;
            }
            let c = self.cd[i][usize::from(self.sel[i])];
            let r = self.req[i];
            for &l in c.leaves() {
                self.refs[l as usize] += 1;
                if r != INF {
                    let q = r.saturating_sub(1);
                    self.req[l as usize] = self.req[l as usize].min(q);
                }
            }
        }
        debug_assert_eq!(self.refs.len(), n);
    }

    /// References the leaves of `c` (not the node itself): the tables that become needed.
    fn ref_cut(&mut self, c: &Cd) -> u32 {
        let mut area = 0;
        for &l in c.leaves() {
            let l = l as usize;
            self.refs[l] += 1;
            if self.refs[l] == 1 && self.body.kind(l) != Kind::Source && !self.cd[l].is_empty() {
                let lc = self.cd[l][usize::from(self.sel[l])];
                area += lc.cost() + self.ref_cut(&lc);
            }
        }
        area
    }

    /// The inverse of [`Net::ref_cut`].
    fn deref_cut(&mut self, c: &Cd) -> u32 {
        let mut area = 0;
        for &l in c.leaves() {
            let l = l as usize;
            self.refs[l] -= 1;
            if self.refs[l] == 0 && self.body.kind(l) != Kind::Source && !self.cd[l].is_empty() {
                let lc = self.cd[l][usize::from(self.sel[l])];
                area += lc.cost() + self.deref_cut(&lc);
            }
        }
        area
    }

    /// One exact local area pass over the nodes in topological order.
    fn exact(&mut self, est: &[f64]) {
        let body = self.body;
        for &v in body.waves.all() {
            let i = v as usize;
            if body.kind(i) == Kind::Source || self.cd[i].is_empty() {
                continue;
            }
            if self.refs[i] == 0 {
                // Not in the cover: the flow choice keeps its value and arrival current.
                let p = self.pick(i, est, false, INF);
                self.sel[i] = p.sel;
                self.arr[i] = p.arr;
                self.flow[i] = p.flow;
                continue;
            }
            let old = self.cd[i][usize::from(self.sel[i])];
            self.deref_cut(&old);
            let mut best: Option<(u32, u32, u8, u16)> = None;
            let cands = self.cd[i].clone();
            for (j, c) in cands.iter().enumerate() {
                let arr = self.arrival(c);
                if arr > self.req[i] {
                    continue;
                }
                let area = c.cost() + self.ref_cut(c);
                self.deref_cut(c);
                let key = (area, arr, c.len, j as u16);
                if best.is_none_or(|b| key < b) {
                    best = Some(key);
                }
            }
            // The old cut met its required time before and the leaves are as they were.
            let (j, arr) = best.map_or((self.sel[i], self.arrival(&old)), |b| (b.3, b.1));
            let chosen = cands[usize::from(j)];
            self.ref_cut(&chosen);
            self.sel[i] = j;
            self.arr[i] = arr;
        }
    }
}

/// The LUT cover of the logic that the output ports of module `m` read.
///
/// The outputs are the drivers of the output port bits; a driver that is a cut point (an input,
/// a register or cell output, the constant) needs no table.
#[must_use]
pub fn lut_cover(ir: &BitIr, m: BModuleId, mode: LutMode, opts: &LutOpts) -> LutCover {
    let body = Body::new(ir, m, &ir.nodes_of(m), None);
    let lim = Limits {
        k: opts.k,
        keep: opts.keep,
        slot: false,
    };
    let cuts = match mode {
        LutMode::Size => enumerate(&body, &Unit, lim, TASK_COST).0,
        LutMode::Depth => enumerate(&body, &LutDepth, lim, TASK_COST).0,
    };
    let n = body.len();
    let cd: Vec<Vec<Cd>> = map_range(n, |i| {
        if body.kind(i) == Kind::Source {
            return Vec::new();
        }
        let set = cuts.set(i);
        let set = &set[..set.len().saturating_sub(1)];
        set.iter()
            .map(|c| {
                let mut leaf = [0u32; MAX_LEAVES];
                for (x, l) in c.leaves().iter().enumerate() {
                    leaf[x] = body.index(*l).map_or(0, |v| v as u32);
                }
                Cd {
                    leaf,
                    len: c.size(),
                    tt: c.tt(),
                }
            })
            .collect()
    });
    let mut outputs: Vec<Lit> = Vec::new();
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        if info.dir == BitPortDir::Out {
            outputs.push(Lit::from_raw(info.driver));
        }
    }
    let mut roots: Vec<usize> = outputs
        .iter()
        .filter_map(|l| body.index(l.node()))
        .filter(|&i| body.kind(i) != Kind::Source && !cd[i].is_empty())
        .collect();
    roots.sort_unstable();
    // One reference per output port bit: two ports on one node keep it alive twice.
    let mut net = Net {
        body: &body,
        cd,
        sel: vec![0; n],
        arr: vec![0; n],
        flow: vec![0.0; n],
        refs: vec![0; n],
        req: vec![INF; n],
        outs: roots,
    };
    let mut est: Vec<f64> = (0..n).map(|i| f64::from(body.uses[i].max(1))).collect();
    let depth_mode = mode == LutMode::Depth;
    net.forward(&est, depth_mode, false);
    let label_depth = net.outs.iter().map(|&o| net.arr[o]).max().unwrap_or(0);
    let bound = if depth_mode { label_depth } else { INF };
    net.refresh(bound);
    for _ in 0..opts.flow_passes {
        est = (0..n).map(|i| f64::from(net.refs[i].max(1))).collect();
        net.forward(&est, false, depth_mode);
        net.refresh(bound);
    }
    for _ in 0..opts.exact_passes {
        est = (0..n).map(|i| f64::from(net.refs[i].max(1))).collect();
        net.exact(&est);
        net.refresh(bound);
    }
    finish(&net, &body, outputs, label_depth)
}

/// The tables of the final selection, in wave order, and their levels.
fn finish(net: &Net<'_>, body: &Body<'_>, outputs: Vec<Lit>, label_depth: u32) -> LutCover {
    let n = body.len();
    let mut level = vec![0u32; n];
    let mut luts = Vec::new();
    for &v in body.waves.all() {
        let i = v as usize;
        if net.refs[i] == 0 || body.kind(i) == Kind::Source || net.cd[i].is_empty() {
            continue;
        }
        let c = net.cd[i][usize::from(net.sel[i])];
        level[i] = c
            .leaves()
            .iter()
            .map(|&l| level[l as usize])
            .max()
            .map_or(0, |m| m + 1);
        if c.len == 0 {
            continue;
        }
        luts.push(Lut {
            root: NodeId::new(body.ids[i]),
            leaves: c
                .leaves()
                .iter()
                .map(|&l| NodeId::new(body.ids[l as usize]))
                .collect(),
            tt: c.tt,
        });
    }
    let levels = net.outs.iter().map(|&o| level[o]).max().unwrap_or(0);
    LutCover {
        luts,
        outputs,
        levels,
        label_depth,
    }
}

/// Checks `cover` against the Bit IR by simulation: each table equals the cone it replaces
/// (its root has the value of the node, on the values the network computes for its leaves) and
/// each output literal has the value of the Bit IR, on `64 * rounds` patterns drawn from `seed`
/// over every cut point of the logic. Returns the first difference.
///
/// # Errors
/// A text that names the root node of the first table that differs, or the output.
pub fn lut_check(
    ir: &BitIr,
    m: BModuleId,
    cover: &LutCover,
    rounds: u32,
    seed: u64,
) -> Result<(), String> {
    let body = Body::new(ir, m, &ir.nodes_of(m), None);
    let n = body.len();
    let mut aig = vec![0u64; n];
    let mut net = vec![0u64; n];
    let mut is_lut = vec![false; n];
    let mut at_lut = vec![usize::MAX; n];
    for (t, l) in cover.luts.iter().enumerate() {
        let i = body
            .index(l.root)
            .ok_or_else(|| format!("table root {} is not a node of the module", l.root.raw()))?;
        is_lut[i] = true;
        at_lut[i] = t;
    }
    for round in 0..rounds {
        for &v in body.waves.all() {
            let i = v as usize;
            let raw = body.ids[i];
            if body.kind(i) == Kind::Source {
                let x = if raw == 0 {
                    0
                } else {
                    mix(seed ^ (u64::from(round) << 40) ^ u64::from(raw))
                };
                aig[i] = x;
                net[i] = x;
                continue;
            }
            let [fa, fb] = ir.fanins(NodeId::new(raw));
            let [a, b] = body.fanin(i);
            let va = aig[a] ^ if fa.is_compl() { u64::MAX } else { 0 };
            let vb = aig[b] ^ if fb.is_compl() { u64::MAX } else { 0 };
            aig[i] = if body.kind(i) == Kind::And {
                va & vb
            } else {
                va ^ vb
            };
        }
        for l in &cover.luts {
            let i = body.index(l.root).unwrap_or(0);
            let mut out = 0u64;
            for lane in 0..64 {
                let mut row = 0usize;
                for (j, leaf) in l.leaves.iter().enumerate() {
                    let li = body
                        .index(*leaf)
                        .ok_or_else(|| format!("leaf {} is unknown", leaf.raw()))?;
                    row |= (((net[li] >> lane) & 1) as usize) << j;
                }
                out |= ((l.tt >> row) & 1) << lane;
            }
            net[i] = out;
            if out != aig[i] {
                return Err(format!(
                    "the table of node {} differs from its cone (round {round})",
                    l.root.raw()
                ));
            }
        }
        for o in &cover.outputs {
            let Some(i) = body.index(o.node()) else {
                continue;
            };
            if is_lut[i] || body.kind(i) == Kind::Source {
                // The value the network gives: a table or a cut point.
                let (a, b) = (aig[i], net[i]);
                if a != b {
                    return Err(format!("output node {} differs", o.node().raw()));
                }
            } else if body.kind(i) != Kind::Source {
                return Err(format!(
                    "output node {} is logic and has no table",
                    o.node().raw()
                ));
            }
        }
    }
    Ok(())
}

/// `SplitMix64` finaliser: the pattern of a cut point.
fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
