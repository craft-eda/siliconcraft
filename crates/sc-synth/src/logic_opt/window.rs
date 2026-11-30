//! The window planner of the stage `logic_opt`: the jobs of a module cut into windows of a fixed
//! estimated cost.
//!
//! A window is a set of gates of one job. The planner works on the gates of one job at a time
//! (a region-tag group, or the loop job of groups that read each other) and returns the windows
//! in splice order, each as the pieces a [`crate::logic_opt::Part`] needs.
//!
//! 1. **Regions** ([`Body`]): the connected sets of gates between cut points, found once per
//!    body and round, in parallel by blocks of node IDs with a union-find merge in block order.
//! 2. **Cost** ([`cost`]): a fixed function of the gate count. `gates_within` is its inverse.
//!    Nothing is timed at run time.
//! 3. **Cuts** ([`plan_job`]): a region above the window cost is cut by recursive min-cut
//!    bisection (METIS on the clique expansion of the nets); the sets of a level are bisected in
//!    parallel. Regions within the cost are packed best fit.
//! 4. **Order**: windows that read each other (a strongly connected component of the window
//!    graph) are merged; a merged window above twice the cost is cut again into consecutive
//!    chunks of a topological order of its gates, so every seam edge goes from an earlier chunk
//!    to a later one. The windows are then ordered consumers first.
//! 5. **Round 2**: the gates within [`SEAM_LEVELS`] levels of a seam of the round before are
//!    contracted into one vertex (up to half the window cost) before the bisection.
//! 6. **Order** ([`structure`]): every choice between equal candidates (the vertex order and seed of
//!    METIS, the packing, the contracted seams, the chunks of a merged window, the window order)
//!    follows a structural rank of the gates, never a node number, so the plan is the same under any
//!    numbering of the same design.
//!
//! METIS keeps its random state in the process (`GKlib`, `rand`), so its calls go through one
//! lock; every call sets its own seed, so a call gives the same answer in any order. This is the
//! serial part of the planner, and the page states its measured share.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, NodeId};
use sc_kernel::try_map;

/// The gates of a block of the region search and of the cross-window scans.
pub const BLOCK: usize = 16_384;

/// Nets with more gate pins than this are left out of the graph that METIS cuts (they still
/// count as cut nets of the result).
pub const NET_CAP: usize = 64;

/// The levels of fan-in and fan-out around a seam that round 2 contracts.
pub const SEAM_LEVELS: u32 = 3;

/// The weight of a pair of a net of `p` pins is `PAIR_WEIGHT / (p - 1)`.
const PAIR_WEIGHT: i64 = 1000;

/// The exponent of the cost function, fitted offline (see the design page).
pub const COST_EXPONENT: f64 = 1.3;

/// The gate count at which the cost equals the gate count.
pub const COST_UNIT_GATES: f64 = 1000.0;

/// The estimated cost of a window of `gates` gates (and and xor nodes): the work of recipe A
/// and of the self-check, a fixed function of the gate count, `g * (g / 1000)^(e - 1)`.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "gate counts are far below 2^52")]
pub fn cost(gates: usize) -> f64 {
    let g = gates as f64;
    g * libm::pow(g / COST_UNIT_GATES, COST_EXPONENT - 1.0)
}

/// The most gates a window of cost at most `limit` holds: the inverse of [`cost`], at least 1.
#[must_use]
pub fn gates_within(limit: f64) -> usize {
    let (mut lo, mut hi) = (1usize, 1usize << 31);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if cost(mid) <= limit {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// The settings of the planner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowSettings {
    /// The target cost `W` of a window (`logic_opt.window_cost`).
    pub cost: f64,
    /// The most rounds (`logic_opt.rounds`).
    pub rounds: u32,
    /// A round whose gain, as a share of the area before it, is below this ends the loop
    /// (`logic_opt.round_gain`).
    pub round_gain: f64,
    /// The index of the round being planned, from 0.
    pub round: u32,
    /// The run seed.
    pub seed: u64,
    /// Run each job whole first (one run of the worker, one check of its answer); the windows
    /// plan only when a job is refused whole. Off in the tests of the planner.
    pub whole_first: bool,
    /// Plan only the modules that received a copy of the stage `lower` (they have a scope tree);
    /// the others were run whole by the pass before and are left alone in the rounds. Off: every
    /// module is planned (`logic_opt.windows`).
    pub copied_only: bool,
}

/// What a plan did, added up over jobs and rounds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanStats {
    /// Regions found in the jobs that were cut.
    pub regions: u32,
    /// Windows that were run.
    pub windows: u32,
    /// Nets read by gates of another window.
    pub cut_nets: u32,
    /// Windows that were merged into another because they read each other.
    pub merged: u32,
    /// Merged windows above twice the cost that were cut along a topological order.
    pub split: u32,
    /// Seams of the round before whose neighbourhood was contracted.
    pub contracted: u32,
    /// Seams of the round before that stayed seams: the contraction would pass the cap.
    pub seams_left: u32,
    /// Calls of METIS.
    pub bisections: u32,
}

impl PlanStats {
    /// The sum of two.
    pub fn add(&mut self, o: PlanStats) {
        self.regions += o.regions;
        self.windows += o.windows;
        self.cut_nets += o.cut_nets;
        self.merged += o.merged;
        self.split += o.split;
        self.contracted += o.contracted;
        self.seams_left += o.seams_left;
        self.bisections += o.bisections;
    }
}

/// A window as a job needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// The gates that something outside the window reads, in node-ID order.
    pub outs: Vec<NodeId>,
    /// The sources the cone of `outs` reads that are not gates of the window, in node-ID order.
    pub inputs: Vec<NodeId>,
    /// The outputs that other windows of the same job read (a subset of `outs`).
    pub seams: Vec<NodeId>,
    /// The gates of the window.
    pub gates: usize,
}

/// The regions of the gates of a module body, found once.
pub struct Body {
    gates: Vec<NodeId>,
    label: Vec<u32>,
    /// The position of each scope of the module among its scopes by instance path.
    scope: Vec<u32>,
}

fn find(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        let up = parent[parent[i as usize] as usize];
        parent[i as usize] = up;
        i = up;
    }
    i
}

impl Body {
    /// The regions of `gates` (sorted by node ID): gates that read each other and are in the
    /// same group. The blocks of `BLOCK` gates collect their edges in parallel; the union-find
    /// merge is serial, in block order (about two edges per gate), and the smaller index is
    /// the root, so the labels do not depend on the thread count.
    ///
    /// # Errors
    /// None in practice; the signature is that of `try_map`.
    pub fn new(
        ir: &BitIr,
        gates: Vec<NodeId>,
        group: &(dyn Fn(NodeId) -> Option<u32> + Sync),
    ) -> Result<Body, Diagnostic> {
        let n = gates.len();
        let starts: Vec<usize> = (0..n).step_by(BLOCK).collect();
        let blocks = try_map(&starts, |_, &a| {
            let b = (a + BLOCK).min(n);
            let mut edges: Vec<(u32, u32)> = Vec::new();
            for i in a..b {
                let gi = gates[i];
                let grp = group(gi);
                for f in ir.fanins(gi) {
                    if let Ok(k) = gates.binary_search(&f.node())
                        && group(gates[k]) == grp
                    {
                        edges.push((u32::try_from(k).unwrap_or(u32::MAX), to32(i)));
                    }
                }
            }
            Ok(edges)
        })?;
        let mut parent: Vec<u32> = (0..to32(n)).collect();
        for edges in blocks {
            for (k, i) in edges {
                let (a, b) = (find(&mut parent, k), find(&mut parent, i));
                if a != b {
                    parent[a.max(b) as usize] = a.min(b);
                }
            }
        }
        let label = (0..to32(n)).map(|i| find(&mut parent, i)).collect();
        let scope = gates
            .first()
            .and_then(|&g| ir.node_module(g))
            .map_or_else(Vec::new, |m| scope_ordinals(ir, m));
        Ok(Body {
            gates,
            label,
            scope,
        })
    }

    /// The region label of a gate of the body.
    fn label_of(&self, n: NodeId) -> u32 {
        self.gates
            .binary_search(&n)
            .map_or(u32::MAX, |i| self.label[i])
    }
}

fn to32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The structural order of the gates of a job: a function of the logic and of the names of its
/// sources, never of the node numbers.
///
/// `hash[i]` of gate `i` of the job is the hash of its cone: its kind and the hashes of its
/// fanins (as a pair that does not depend on their order, with the complements), down to the
/// sources, which count by their declared name (`BitIr::leaf_label`; a source without one by
/// its kind, and a gate of another job by its kind). `rank[i]` is the position of the gate in a
/// depth-first post-order that starts at the gates no gate of the job reads, in order of hash,
/// and visits the fanins in order of hash, so the order is topological and a cone is
/// contiguous. Equal hashes (two sources with one name, or equal cones, which structural
/// hashing has merged) are told apart by node number, the only place where a number decides.
pub struct Structure {
    /// The rank of each gate of the job.
    pub rank: Vec<u32>,
    /// The cone hash of each gate of the job.
    pub hash: Vec<u64>,
}

fn word(bytes: &[u8]) -> u64 {
    let h = blake3::hash(bytes);
    let mut w = [0u8; 8];
    w.copy_from_slice(&h.as_bytes()[..8]);
    u64::from_le_bytes(w)
}

fn source_hash(ir: &BitIr, n: NodeId) -> u64 {
    if n.raw() == 0 {
        return mix(1);
    }
    let kind = ir.node_kind(n) as u64;
    match ir.leaf_label(n) {
        Some((name, k)) => mix(word(name.as_bytes()) ^ mix(u64::from(k) + 2) ^ (kind << 56)),
        None => mix(0x5eed ^ (kind << 56)),
    }
}

/// The position of each scope of module `m` among its scopes by instance path (empty for a
/// module without a scope tree). One pass over the scope rows of the design and a sort of the
/// paths of the module: [`Body::new`] makes it once for a body and round, never for a job.
#[must_use]
pub fn scope_ordinals(ir: &BitIr, m: sc_bit::BModuleId) -> Vec<u32> {
    let Some((parents, names)) = ir.scope_tree(m) else {
        return Vec::new();
    };
    let mut path: Vec<String> = Vec::with_capacity(parents.len());
    for (k, &p) in parents.iter().enumerate() {
        let up = if p == u32::MAX || p as usize >= k {
            ""
        } else {
            path[p as usize].as_str()
        };
        path.push(sc_core::hier_name::object_parts(up, ir.str(names[k])).concat());
    }
    let mut by_path: Vec<u32> = (0..to32(path.len())).collect();
    by_path.sort_unstable_by(|&a, &b| path[a as usize].cmp(&path[b as usize]).then(a.cmp(&b)));
    let mut ord = vec![0u32; path.len()];
    for (r, &k) in by_path.iter().enumerate() {
        ord[k as usize] = to32(r);
    }
    ord
}

/// See [`Structure`]. Serial, linear in the gates of the job (a binary search for each fanin);
/// the planner's cut calls that follow cost more.
#[must_use]
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the hash walk, the sinks and the post-order in one place; i, n, g, f, k are gates and operands"
)]
pub fn structure(ir: &BitIr, job_gates: &[u32], scope: &[u32]) -> Structure {
    let n = job_gates.len();
    let scope_of = |i: u32| -> u32 {
        if scope.is_empty() {
            return 0;
        }
        let o = ir.node_origin(NodeId::new(job_gates[i as usize])) as usize;
        scope.get(o).copied().unwrap_or(0)
    };
    let kids = |i: usize| -> [u32; 2] {
        let mut k = [NONE; 2];
        for (s, f) in ir.fanins(NodeId::new(job_gates[i])).into_iter().enumerate() {
            if let Ok(j) = job_gates.binary_search(&f.node().raw()) {
                k[s] = to32(j);
            }
        }
        k
    };
    let lit_hash = |hash: &[u64], f: sc_bit::Lit| -> u64 {
        let c = if f.is_compl() {
            0x9e37_79b9_7f4a_7c15
        } else {
            0
        };
        let base = match job_gates.binary_search(&f.node().raw()) {
            Ok(j) => hash[j],
            Err(_) => match ir.node_kind(f.node()) {
                sc_bit::NodeKind::And | sc_bit::NodeKind::Xor => {
                    mix(0xa11d ^ ir.node_kind(f.node()) as u64)
                }
                _ => source_hash(ir, f.node()),
            },
        };
        base ^ c
    };
    let mut hash = vec![0u64; n];
    let mut state = vec![0u8; n];
    let mut stack: Vec<u32> = Vec::new();
    for root in 0..n {
        if state[root] != 0 {
            continue;
        }
        stack.push(to32(root));
        while let Some(&top) = stack.last() {
            let i = top as usize;
            match state[i] {
                2 => {
                    stack.pop();
                }
                0 => {
                    state[i] = 1;
                    for k in kids(i) {
                        if k != NONE && state[k as usize] == 0 {
                            stack.push(k);
                        }
                    }
                }
                _ => {
                    let g = NodeId::new(job_gates[i]);
                    let f = ir.fanins(g);
                    let (mut a, mut b) = (lit_hash(&hash, f[0]), lit_hash(&hash, f[1]));
                    if a > b {
                        std::mem::swap(&mut a, &mut b);
                    }
                    hash[i] = mix(mix(a ^ ((ir.node_kind(g) as u64) << 56)) ^ b.rotate_left(17));
                    state[i] = 2;
                    stack.pop();
                }
            }
        }
    }
    // The gates no gate of the job reads, by hash.
    let mut read = vec![false; n];
    for i in 0..n {
        for k in kids(i) {
            if k != NONE {
                read[k as usize] = true;
            }
        }
    }
    let mut sinks: Vec<u32> = (0..to32(n)).filter(|&i| !read[i as usize]).collect();
    sinks.sort_unstable_by_key(|&i| (scope_of(i), hash[i as usize], i));
    let mut rank = vec![NONE; n];
    let mut next = 0u32;
    let mut seen = vec![false; n];
    let sorted_kids = |i: u32| -> Vec<u32> {
        let mut k: Vec<u32> = kids(i as usize)
            .into_iter()
            .filter(|&k| k != NONE)
            .collect();
        k.sort_unstable_by_key(|&j| (hash[j as usize], j));
        k.dedup();
        k
    };
    let mut frames: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut visit = |start: u32, seen: &mut Vec<bool>, rank: &mut Vec<u32>, next: &mut u32| {
        if seen[start as usize] {
            return;
        }
        seen[start as usize] = true;
        frames.push((start, sorted_kids(start)));
        while let Some((v, ks)) = frames.last_mut() {
            if let Some(c) = ks.pop() {
                // `ks` is sorted by hash, ascending, and popped from the back: the operand with the
                // greatest hash is visited first.
                if !seen[c as usize] {
                    seen[c as usize] = true;
                    let kk = sorted_kids(c);
                    frames.push((c, kk));
                }
            } else {
                rank[*v as usize] = *next;
                *next += 1;
                frames.pop();
            }
        }
    };
    for &s in &sinks {
        visit(s, &mut seen, &mut rank, &mut next);
    }
    // Every gate is in the cone of a gate that nothing reads, since the job has no loop.
    Structure { rank, hash }
}

impl Structure {
    /// The least rank of a set of gates (job-local indices).
    fn first(&self, list: &[u32]) -> u32 {
        list.iter()
            .map(|&i| self.rank[i as usize])
            .min()
            .unwrap_or(NONE)
    }
}

/// Plans the windows of one job and returns them in splice order (a window before every window
/// it reads from).
///
/// `job_gates` are the gates of the job (node IDs ascending), `outs` its outputs (ascending),
/// `seams` the seams of the round before as node IDs (ascending).
///
/// # Errors
/// None in practice; the signature is that of `try_map`.
pub fn plan_job(
    ir: &BitIr,
    body: &Body,
    job_gates: &[u32],
    outs: &[NodeId],
    set: &WindowSettings,
    seams: &[u32],
    stats: &mut PlanStats,
) -> Result<Vec<Piece>, Diagnostic> {
    let gmax = gates_within(set.cost);
    let n = job_gates.len();
    let mut windows: Vec<Vec<u32>> = Vec::new();
    let ord = &structure(ir, job_gates, &body.scope);
    if n <= gmax {
        windows.push((0..to32(n)).collect());
    } else {
        let mut by_region: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (i, &g) in job_gates.iter().enumerate() {
            by_region
                .entry(body.label_of(NodeId::new(g)))
                .or_default()
                .push(to32(i));
        }
        stats.regions += to32(by_region.len());
        let mut small: Vec<Vec<u32>> = Vec::new();
        let mut big: Vec<Vec<u32>> = Vec::new();
        let mut regions: Vec<Vec<u32>> = by_region.into_values().collect();
        regions.sort_by_key(|l| ord.first(l));
        for list in regions {
            if list.len() <= gmax {
                small.push(list);
            } else {
                big.push(list);
            }
        }
        windows.extend(pack(small, gmax, ord));
        windows.extend(cut_regions(
            ir, job_gates, &big, gmax, set, seams, stats, ord,
        )?);
    }
    finish(ir, job_gates, outs, &windows, gmax, stats, ord)
}

/// Packs regions best fit, largest first, into windows of at most `gmax` gates.
fn pack(mut regions: Vec<Vec<u32>>, gmax: usize, ord: &Structure) -> Vec<Vec<u32>> {
    regions.sort_by(|a, b| b.len().cmp(&a.len()).then(ord.first(a).cmp(&ord.first(b))));
    let mut bins: Vec<Vec<u32>> = Vec::new();
    let mut room: BTreeSet<(usize, usize)> = BTreeSet::new();
    for r in regions {
        let n = r.len();
        if let Some((left, b)) = room.range((n, 0)..).next().copied() {
            room.remove(&(left, b));
            room.insert((left - n, b));
            bins[b].extend(r);
        } else {
            room.insert((gmax.saturating_sub(n), bins.len()));
            bins.push(r);
        }
    }
    for b in &mut bins {
        b.sort_unstable();
    }
    bins.sort_by_key(|b| ord.first(b));
    bins
}

/// One region as the bisection sees it: its gates, their fanins and readers inside the region,
/// and the atom (a gate, or gates contracted around a seam) of each gate.
struct Local {
    /// The index in the job of each gate of the region, ascending.
    job_idx: Vec<u32>,
    /// The region index of the fanins of each gate, or `NONE`.
    fan: Vec<[u32; 2]>,
    /// The readers of each gate inside the region (CSR).
    roff: Vec<u32>,
    rlist: Vec<u32>,
    /// The atom of each gate and the gates of each atom.
    atom_of: Vec<u32>,
    atoms: Vec<Vec<u32>>,
    contracted: u32,
    left: u32,
}

const NONE: u32 = u32::MAX;

impl Local {
    fn new(
        ir: &BitIr,
        job_gates: &[u32],
        list: Vec<u32>,
        seams: &[u32],
        cap: usize,
        contract_seams: bool,
        ord: &Structure,
    ) -> Local {
        let nodes: Vec<u32> = list.iter().map(|&i| job_gates[i as usize]).collect();
        let n = nodes.len();
        let mut fan = vec![[NONE; 2]; n];
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for (i, &g) in nodes.iter().enumerate() {
            for (s, f) in ir.fanins(NodeId::new(g)).into_iter().enumerate() {
                if let Ok(k) = nodes.binary_search(&f.node().raw()) {
                    fan[i][s] = to32(k);
                    pairs.push((to32(k), to32(i)));
                }
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        let mut roff = vec![0u32; n + 1];
        for &(p, _) in &pairs {
            roff[p as usize + 1] += 1;
        }
        for i in 0..n {
            roff[i + 1] += roff[i];
        }
        let rlist: Vec<u32> = pairs.iter().map(|&(_, c)| c).collect();
        let mut loc = Local {
            job_idx: list,
            fan,
            roff,
            rlist,
            atom_of: Vec::new(),
            atoms: Vec::new(),
            contracted: 0,
            left: 0,
        };
        let mut parent: Vec<u32> = (0..to32(n)).collect();
        let mut size = vec![1u32; n];
        // The gates in structural order: the order of the seams that are contracted, of the
        // atoms and so of the vertices that the partitioner sees.
        let mut by_rank: Vec<u32> = (0..to32(n)).collect();
        by_rank.sort_unstable_by_key(|&i| ord.rank[loc.job_idx[i as usize] as usize]);
        if contract_seams {
            let mut cs: Vec<usize> = seams
                .iter()
                .filter_map(|s| nodes.binary_search(s).ok())
                .collect();
            cs.sort_unstable_by_key(|&c| ord.rank[loc.job_idx[c] as usize]);
            for c in cs {
                loc.contract(c, cap, &mut parent, &mut size);
            }
        }
        let mut atom_id: BTreeMap<u32, u32> = BTreeMap::new();
        let mut atom_of = vec![0u32; n];
        let mut atoms: Vec<Vec<u32>> = Vec::new();
        for &i in &by_rank {
            let r = find(&mut parent, i);
            let a = *atom_id.entry(r).or_insert_with(|| {
                atoms.push(Vec::new());
                to32(atoms.len() - 1)
            });
            atom_of[i as usize] = a;
            atoms[a as usize].push(i);
        }
        loc.atom_of = atom_of;
        loc.atoms = atoms;
        loc
    }

    /// Contracts the gates within [`SEAM_LEVELS`] levels of the seam `c` in fan-in and fan-out
    /// into one atom, unless the atom would pass `cap` gates.
    fn contract(&mut self, c: usize, cap: usize, parent: &mut [u32], size: &mut [u32]) {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        seen.insert(to32(c));
        // The two directions are walked on their own, so a level is a distance along one
        // direction.
        for down in [false, true] {
            let mut frontier = vec![to32(c)];
            for _ in 0..SEAM_LEVELS {
                let mut next = Vec::new();
                for &g in &frontier {
                    let g = g as usize;
                    if down {
                        let (a, b) = (self.roff[g] as usize, self.roff[g + 1] as usize);
                        next.extend(self.rlist[a..b].iter().copied());
                    } else {
                        next.extend(self.fan[g].iter().copied().filter(|&f| f != NONE));
                    }
                }
                next.sort_unstable();
                next.dedup();
                seen.extend(next.iter().copied());
                frontier = next;
            }
        }
        let mut roots: BTreeSet<u32> = BTreeSet::new();
        for &g in &seen {
            roots.insert(find(parent, g));
        }
        let total: usize = roots.iter().map(|&r| size[r as usize] as usize).sum();
        if roots.len() < 2 {
            return;
        }
        if total > cap {
            self.left += 1;
            return;
        }
        let first = *roots.iter().next().unwrap_or(&0);
        for &r in &roots {
            if r != first {
                parent[r as usize] = first;
                size[first as usize] += size[r as usize];
            }
        }
        self.contracted += 1;
    }
}

/// The lock around METIS: its random state is global to the process.
static METIS: Mutex<()> = Mutex::new(());

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Cuts the atoms of a set into two. `None` when the set has one atom.
#[allow(
    clippy::too_many_lines,
    reason = "graph build, the call and the fallback in one place"
)]
fn bisect(loc: &Local, set: &[u32], seed: u64) -> Option<(Vec<u32>, Vec<u32>)> {
    if set.len() < 2 {
        return None;
    }
    let weight = |a: u32| loc.atoms[a as usize].len();
    let pos = |a: u32| set.binary_search(&a).ok();
    let mut pairs: Vec<(u32, u32, i64)> = Vec::new();
    let mut pins: Vec<u32> = Vec::new();
    for (p, &a) in set.iter().enumerate() {
        for &d in &loc.atoms[a as usize] {
            let (lo, hi) = (
                loc.roff[d as usize] as usize,
                loc.roff[d as usize + 1] as usize,
            );
            pins.clear();
            pins.push(to32(p));
            let mut gate_pins = 1;
            for &r in &loc.rlist[lo..hi] {
                if let Some(q) = pos(loc.atom_of[r as usize]) {
                    pins.push(to32(q));
                    gate_pins += 1;
                }
            }
            if !(2..=NET_CAP).contains(&gate_pins) {
                continue;
            }
            pins.sort_unstable();
            pins.dedup();
            if pins.len() < 2 {
                continue;
            }
            let w = (PAIR_WEIGHT / (i64::from(to32(pins.len())) - 1)).max(1);
            for &u in &pins {
                for &v in &pins {
                    if u != v {
                        pairs.push((u, v, w));
                    }
                }
            }
        }
    }
    pairs.sort_unstable_by_key(|&(u, v, _)| (u, v));
    let mut xadj: Vec<metis::Idx> = vec![0; set.len() + 1];
    let mut adjncy: Vec<metis::Idx> = Vec::new();
    let mut adjwgt: Vec<metis::Idx> = Vec::new();
    let mut i = 0;
    while i < pairs.len() {
        let (u, v, mut w) = pairs[i];
        i += 1;
        while i < pairs.len() && pairs[i].0 == u && pairs[i].1 == v {
            w += pairs[i].2;
            i += 1;
        }
        adjncy.push(metis::Idx::try_from(v).unwrap_or(0));
        adjwgt.push(metis::Idx::try_from(w.min(1 << 24)).unwrap_or(1));
        xadj[u as usize + 1] += 1;
    }
    for k in 0..set.len() {
        xadj[k + 1] += xadj[k];
    }
    let vwgt: Vec<metis::Idx> = set
        .iter()
        .map(|&a| metis::Idx::try_from(weight(a)).unwrap_or(metis::Idx::MAX))
        .collect();
    let mut part: Vec<metis::Idx> = vec![0; set.len()];
    let mut ok = false;
    if !adjncy.is_empty() {
        let _lock = METIS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seed = metis::Idx::try_from(seed & 0x7fff_ffff).unwrap_or(1);
        ok = metis::Graph::new(1, 2, &xadj, &adjncy).is_ok_and(|g| {
            g.set_vwgt(&vwgt)
                .set_adjwgt(&adjwgt)
                .set_option(metis::option::Seed(seed))
                .part_kway(&mut part)
                .is_ok()
        });
    }
    let sides = |part: &[metis::Idx]| {
        let (mut l, mut r) = (Vec::new(), Vec::new());
        for (p, &a) in set.iter().enumerate() {
            if part[p] == 0 {
                l.push(a);
            } else {
                r.push(a);
            }
        }
        (l, r)
    };
    let (l, r) = sides(&part);
    if ok && !l.is_empty() && !r.is_empty() {
        return Some((l, r));
    }
    // No edges, or METIS gave one side: cut the order of the atoms at half the weight.
    let total: usize = set.iter().map(|&a| weight(a)).sum();
    let mut acc = 0;
    let mut cut = 1;
    for (k, &a) in set.iter().enumerate() {
        acc += weight(a);
        if acc * 2 >= total {
            cut = (k + 1).clamp(1, set.len() - 1);
            break;
        }
    }
    Some((set[..cut].to_vec(), set[cut..].to_vec()))
}

/// Cuts the regions above `gmax` gates into windows by recursive bisection and returns the
/// windows as job-local gate indices. The sets of one level, of all regions together, are
/// bisected in parallel and the results are read in order.
#[allow(
    clippy::too_many_arguments,
    reason = "the job, its regions, the settings and the order of one plan"
)]
fn cut_regions(
    ir: &BitIr,
    job_gates: &[u32],
    big: &[Vec<u32>],
    gmax: usize,
    set: &WindowSettings,
    seams: &[u32],
    stats: &mut PlanStats,
    ord: &Structure,
) -> Result<Vec<Vec<u32>>, Diagnostic> {
    if big.is_empty() {
        return Ok(Vec::new());
    }
    let cap = (gates_within(set.cost / 2.0)).max(1);
    let contract_seams = set.round > 0 && !seams.is_empty();
    let locals: Vec<Local> = try_map(big, |_, list| {
        Ok(Local::new(
            ir,
            job_gates,
            list.clone(),
            seams,
            cap,
            contract_seams,
            ord,
        ))
    })?;
    for l in &locals {
        stats.contracted += l.contracted;
        stats.seams_left += l.left;
    }
    // (region, atoms of the set)
    let mut frontier: Vec<(usize, Vec<u32>)> = locals
        .iter()
        .enumerate()
        .map(|(r, l)| (r, (0..to32(l.atoms.len())).collect()))
        .collect();
    let weight = |r: usize, s: &[u32]| -> usize {
        s.iter().map(|&a| locals[r].atoms[a as usize].len()).sum()
    };
    loop {
        let todo: Vec<usize> = (0..frontier.len())
            .filter(|&k| {
                let (r, s) = &frontier[k];
                s.len() > 1 && weight(*r, s) > gmax
            })
            .collect();
        if todo.is_empty() {
            break;
        }
        let halves = try_map(&todo, |_, &k| {
            let (r, s) = &frontier[k];
            let first = locals[*r].job_idx[locals[*r].atoms[s[0] as usize][0] as usize];
            let seed = mix(set.seed ^ (u64::from(set.round) << 40) ^ ord.hash[first as usize]);
            Ok(bisect(&locals[*r], s, seed))
        })?;
        stats.bisections += to32(halves.iter().flatten().count());
        let mut next: Vec<(usize, Vec<u32>)> = Vec::with_capacity(frontier.len() + todo.len());
        let mut h = halves.into_iter();
        let mut t = todo.iter().peekable();
        for (k, (r, s)) in std::mem::take(&mut frontier).into_iter().enumerate() {
            if t.peek() == Some(&&k) {
                t.next();
                match h.next().flatten() {
                    Some((a, b)) => {
                        next.push((r, a));
                        next.push((r, b));
                    }
                    None => next.push((r, s)),
                }
            } else {
                next.push((r, s));
            }
        }
        frontier = next;
    }
    let mut out = Vec::with_capacity(frontier.len());
    for (r, s) in frontier {
        let l = &locals[r];
        let mut w: Vec<u32> = s
            .iter()
            .flat_map(|&a| l.atoms[a as usize].iter().map(|&g| l.job_idx[g as usize]))
            .collect();
        w.sort_unstable();
        out.push(w);
    }
    Ok(out)
}

/// The window edges and the producer gates of [`cross`].
type Cross = (Vec<(u32, u32)>, Vec<u32>);

/// The edges between windows and the seam nets of an assignment of the gates of a job: for every
/// gate that reads a gate of another window, the edge `producer window -> consumer window` and
/// the producer gate. Scanned by blocks, merged sorted.
fn cross(ir: &BitIr, job_gates: &[u32], assign: &[u32]) -> Result<Cross, Diagnostic> {
    let n = job_gates.len();
    let starts: Vec<usize> = (0..n).step_by(BLOCK).collect();
    let blocks = try_map(&starts, |_, &a| {
        let b = (a + BLOCK).min(n);
        let mut edges: Vec<(u32, u32)> = Vec::new();
        let mut seam: Vec<u32> = Vec::new();
        for i in a..b {
            for f in ir.fanins(NodeId::new(job_gates[i])) {
                if let Ok(k) = job_gates.binary_search(&f.node().raw())
                    && assign[k] != assign[i]
                {
                    edges.push((assign[k], assign[i]));
                    seam.push(job_gates[k]);
                }
            }
        }
        edges.sort_unstable();
        edges.dedup();
        seam.sort_unstable();
        seam.dedup();
        Ok((edges, seam))
    })?;
    let mut edges = Vec::new();
    let mut seams = Vec::new();
    for (e, s) in blocks {
        edges.extend(e);
        seams.extend(s);
    }
    edges.sort_unstable();
    edges.dedup();
    seams.sort_unstable();
    seams.dedup();
    Ok((edges, seams))
}

/// The strongly connected components of a graph of `n` vertices with the sorted edge list
/// `edges`, as a component number for each vertex. Iterative Tarjan; the numbers follow the
/// order in which components are completed, from vertex 0 up.
fn scc(n: usize, edges: &[(u32, u32)]) -> Vec<u32> {
    let mut off = vec![0usize; n + 1];
    for &(a, _) in edges {
        off[a as usize + 1] += 1;
    }
    for i in 0..n {
        off[i + 1] += off[i];
    }
    let adj: Vec<u32> = edges.iter().map(|&(_, b)| b).collect();
    let mut index = vec![NONE; n];
    let mut low = vec![0u32; n];
    let mut on = vec![false; n];
    let mut comp = vec![NONE; n];
    let mut stack: Vec<u32> = Vec::new();
    let mut next = 0u32;
    let mut ncomp = 0u32;
    for root in 0..n {
        if index[root] != NONE {
            continue;
        }
        let mut work: Vec<(u32, usize)> = vec![(to32(root), off[root])];
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(to32(root));
        on[root] = true;
        while let Some(&mut (v, ref mut it)) = work.last_mut() {
            let v = v as usize;
            if *it < off[v + 1] {
                let w = adj[*it] as usize;
                *it += 1;
                if index[w] == NONE {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(to32(w));
                    on[w] = true;
                    work.push((to32(w), off[w]));
                } else if on[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                work.pop();
                if let Some(&(p, _)) = work.last() {
                    low[p as usize] = low[p as usize].min(low[v]);
                }
                if low[v] == index[v] {
                    while let Some(w) = stack.pop() {
                        on[w as usize] = false;
                        comp[w as usize] = ncomp;
                        if w as usize == v {
                            break;
                        }
                    }
                    ncomp += 1;
                }
            }
        }
    }
    comp
}

/// Cuts the gates `gates` (job-local indices) into `ceil(n / gmax)` consecutive chunks of a
/// topological order (producers first; of the ready gates the one of least structural rank first).
fn topo_chunks(
    ir: &BitIr,
    job_gates: &[u32],
    gates: &[u32],
    gmax: usize,
    ord: &Structure,
) -> Vec<Vec<u32>> {
    let n = gates.len();
    let nodes: Vec<u32> = gates.iter().map(|&i| job_gates[i as usize]).collect();
    let mut indeg = vec![0u32; n];
    let mut readers: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (i, &g) in nodes.iter().enumerate() {
        for f in ir.fanins(NodeId::new(g)) {
            if let Ok(k) = nodes.binary_search(&f.node().raw()) {
                indeg[i] += 1;
                readers[k].push(to32(i));
            }
        }
    }
    let key = |i: u32| Reverse((ord.rank[gates[i as usize] as usize], i));
    let mut ready: BinaryHeap<Reverse<(u32, u32)>> = (0..n)
        .filter(|&i| indeg[i] == 0)
        .map(|i| key(to32(i)))
        .collect();
    let mut order: Vec<u32> = Vec::with_capacity(n);
    while let Some(Reverse((_, i))) = ready.pop() {
        order.push(i);
        for &c in &readers[i as usize] {
            indeg[c as usize] -= 1;
            if indeg[c as usize] == 0 {
                ready.push(key(c));
            }
        }
    }
    if order.len() != n {
        // Not a DAG: cannot happen for a Bit IR that verifies; keep the window whole.
        return vec![gates.to_vec()];
    }
    let chunks = n.div_ceil(gmax).max(1);
    let size = n.div_ceil(chunks);
    order
        .chunks(size)
        .map(|c| {
            let mut v: Vec<u32> = c.iter().map(|&i| gates[i as usize]).collect();
            v.sort_unstable();
            v
        })
        .collect()
}

/// Makes the window graph acyclic, orders the windows consumers first and builds the pieces.
fn finish(
    ir: &BitIr,
    job_gates: &[u32],
    outs: &[NodeId],
    windows: &[Vec<u32>],
    gmax: usize,
    stats: &mut PlanStats,
    ord: &Structure,
) -> Result<Vec<Piece>, Diagnostic> {
    let n = job_gates.len();
    let assign_of = |ws: &[Vec<u32>]| {
        let mut a = vec![0u32; n];
        for (w, list) in ws.iter().enumerate() {
            for &i in list {
                a[i as usize] = to32(w);
            }
        }
        a
    };
    let mut assign = assign_of(windows);
    let (edges, _) = cross(ir, job_gates, &assign)?;
    let comp = scc(windows.len(), &edges);
    let ncomp = comp.iter().copied().max().map_or(0, |m| m as usize + 1);
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); ncomp];
    for (w, &c) in comp.iter().enumerate() {
        groups[c as usize].push(w);
    }
    // Merge each component; the windows are numbered by their least structural rank.
    let two = gates_within(cost(gmax) * 2.0);
    let mut merged_windows: Vec<Vec<u32>> = Vec::new();
    for g in groups {
        if g.len() == 1 {
            merged_windows.push(windows[g[0]].clone());
            continue;
        }
        stats.merged += to32(g.len() - 1);
        let mut all: Vec<u32> = g.iter().flat_map(|&w| windows[w].iter().copied()).collect();
        all.sort_unstable();
        if all.len() > two {
            stats.split += 1;
            merged_windows.extend(topo_chunks(ir, job_gates, &all, gmax, ord));
        } else {
            merged_windows.push(all);
        }
    }
    merged_windows.sort_by_key(|w| ord.first(w));
    assign = assign_of(&merged_windows);
    let (edges, seam_nodes) = cross(ir, job_gates, &assign)?;
    stats.cut_nets += to32(seam_nodes.len());

    let order = consumers_first(&merged_windows, &edges, ord);
    let pieces = try_map(&order, |_, &w| {
        let w = w as usize;
        Ok(piece(
            ir,
            job_gates,
            outs,
            &seam_nodes,
            &assign,
            w,
            &merged_windows[w],
        ))
    })?;
    let pieces: Vec<Piece> = pieces.into_iter().flatten().collect();
    stats.windows += to32(pieces.len());
    Ok(pieces)
}

/// The windows in an order where a window comes before every window it reads from. Of the
/// windows that are ready the one with the least structural rank goes first.
fn consumers_first(windows: &[Vec<u32>], edges: &[(u32, u32)], ord: &Structure) -> Vec<u32> {
    let n = windows.len();
    let mut left = vec![0u32; n];
    let mut producers: Vec<Vec<u32>> = vec![Vec::new(); n];
    for &(p, c) in edges {
        left[p as usize] += 1;
        producers[c as usize].push(p);
    }
    let mut ready: BTreeSet<(u32, u32)> = (0..n)
        .filter(|&w| left[w] == 0)
        .map(|w| (ord.first(&windows[w]), to32(w)))
        .collect();
    let mut order = Vec::with_capacity(n);
    while let Some((_, w)) = ready.pop_first() {
        order.push(w);
        for &p in &producers[w as usize] {
            left[p as usize] -= 1;
            if left[p as usize] == 0 {
                ready.insert((ord.first(&windows[p as usize]), p));
            }
        }
    }
    order
}

/// The piece of window `w`: its outputs (job outputs and seam nets in the window), the inputs
/// of their cone and the seams. `None` when no gate of the window is an output.
fn piece(
    ir: &BitIr,
    job_gates: &[u32],
    outs: &[NodeId],
    seam_nodes: &[u32],
    assign: &[u32],
    w: usize,
    list: &[u32],
) -> Option<Piece> {
    let mut o: Vec<NodeId> = Vec::new();
    let mut seams: Vec<NodeId> = Vec::new();
    for &i in list {
        let g = NodeId::new(job_gates[i as usize]);
        let seam = seam_nodes.binary_search(&g.raw()).is_ok();
        if seam {
            seams.push(g);
        }
        if seam || outs.binary_search(&g).is_ok() {
            o.push(g);
        }
    }
    if o.is_empty() {
        return None;
    }
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut inputs: BTreeSet<u32> = BTreeSet::new();
    let mut stack: Vec<NodeId> = o.clone();
    while let Some(g) = stack.pop() {
        if !seen.insert(g.raw()) {
            continue;
        }
        for f in ir.fanins(g) {
            let c = f.node();
            if c.raw() == 0 {
                continue;
            }
            match job_gates.binary_search(&c.raw()) {
                Ok(k) if assign[k] as usize == w => stack.push(c),
                _ => {
                    inputs.insert(c.raw());
                }
            }
        }
    }
    Some(Piece {
        outs: o,
        inputs: inputs.into_iter().map(NodeId::new).collect(),
        seams,
        gates: list.len(),
    })
}

/// Plans a job from a given assignment of its gates to windows (for tests): `assign[i]` is the
/// window of gate `i` of `job_gates`. Windows that read each other are merged and cut as
/// [`plan_job`] does.
///
/// # Errors
/// As [`plan_job`].
#[doc(hidden)]
pub fn plan_assigned(
    ir: &BitIr,
    job_gates: &[u32],
    outs: &[NodeId],
    assign: &[u32],
    gmax: usize,
    stats: &mut PlanStats,
) -> Result<Vec<Piece>, Diagnostic> {
    let nwin = assign.iter().copied().max().map_or(0, |m| m as usize + 1);
    let mut windows: Vec<Vec<u32>> = vec![Vec::new(); nwin];
    for (i, &w) in assign.iter().enumerate() {
        windows[w as usize].push(to32(i));
    }
    windows.retain(|w| !w.is_empty());
    let scope = job_gates
        .first()
        .and_then(|&g| ir.node_module(NodeId::new(g)))
        .map_or_else(Vec::new, |m| scope_ordinals(ir, m));
    let st = structure(ir, job_gates, &scope);
    finish(ir, job_gates, outs, &windows, gmax, stats, &st)
}
