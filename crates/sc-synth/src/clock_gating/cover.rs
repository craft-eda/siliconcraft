//! The cover search of the clock gating (`synth.clock_gating.hold_cover`): hold conditions of a
//! flop over a cut of its data cone, found where the single-node search of `hold.rs` (the port of
//! `cgt`) finds none. The method, its sources and its departures are on the design page "Clock
//! gating", section "Cover search over a cut".
//!
//! For a flop with output `q`, data `d` and synchronous control `r`, a cover `c` (an OR of
//! cubes over nodes of the cone) is a hold condition when `c & !r -> d == q`. The steps:
//!
//! 0. The searched bits are the ones the single-node search left without an enable. A complete
//!    walk of the data classes each ([`Flow`]); only a bit whose walk meets `q` (`N2`) or ends at
//!    its cap (`Nu`) is searched. A read-only cut of the data (`craft_logic::cut::reconv_cut` over
//!    `craft_logic::BitView`) has at most `hold_cover_vars` variables with `q` and `r` among them.
//!    One sequential run of each module with a searched bit keeps the words of the cut variables
//!    and of `d`, `q` and `r`.
//! 1. The hold function over the cut is a truth table `H0 = (d == q)` with `r = 0`. The primes
//!    are the cubes of its ISOP and of the ISOP of its consensus over `q`. CPML
//!    (`craft_logic::cpml`) picks, for each of `hold_cover_alphas` constraints, the primes of
//!    least literals that stop the clock in a share of the simulated points; the smaller of that
//!    selection and the ISOP between it and `H0` is a cover.
//! 2. Per register, the distinct covers (at most `MAX_COVERS`, the ones that most bits produced
//!    first, none above `MAX_COVER_LITS` literals) are checked on every bit: by the table of the
//!    bit when its cut holds the support of the cover, and by the words of the run (a point with
//!    `c & !r & (d ^ q)` refutes). A cover is kept if it holds on at least one bit and on at
//!    least `min_width` bits with the bits that only the proof can decide.
//! 3. Each kept cover is proved for each bit that is not refuted, by SAT on the module's cone
//!    with the cover encoded in the solver only (`SatCone::prove_cover_hold`), nothing is built
//!    yet. The register takes the cover proved on most bits, then with most ones in the words,
//!    then fewest literals.
//! 4. The caller builds the covers that a register took, once all registers are chosen (serial,
//!    through a hash table local to the build, `record::build_covers`).
//!
//! Parallel work: the class and cut of each bit run in parallel by task (whole registers, cut by
//! cost as `hold.rs`), the run of the words by module, then the tasks of whole registers again,
//! and inside a register the covers of the bits, the checks and the proofs run in parallel by
//! chunks of `BIT_CHUNK` bits, so a wide register has no long tail. Results merge in task and
//! chunk order, so the output is the same at any thread count. Cost of a task (`task_cost`): the
//! cones times the words of a table, plus for each bit the steps of CPML (`alphas * steps / 64`)
//! and `MAX_COVERS` checks and proofs. Memory: a task holds the table of each bit of the
//! register being searched (`2^vars` bits, 8 KiB at 16 variables) and one solver for each chunk
//! in flight; the words are `WORDS` words for each variable of the searched bits of a module.
//! The serial part is the build of the chosen covers, in the caller.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_kernel::{Job, try_map, try_map_costed};
use craft_logic::cpml::{Prime, cpml};
use craft_logic::cut::reconv_cut;
use craft_logic::isop::{MAX_VARS, cover_function, isop, isop_between, neg_bit, pos_bit};
use craft_logic::refactor::cone_truth;
use craft_logic::{BitView, Tt};
use sc_check::ConeSim;

use super::ClockGateFault;
use super::hold::{COST_WALK, HoldOpts, Searched, Task, cut_tasks, levels, register_of, run_lits};
use super::prove::{SatCone, Verdict};

/// The words of 64 points of the run (32 cycles of 32 lanes).
const WORDS: usize = 16;

/// The most primes of one bit: the rest, the least points per literal, is dropped.
const MAX_PRIMES: usize = 256;

/// The most distinct covers of one register that are checked and proved.
const MAX_COVERS: usize = 32;

/// The most literals of a cover (all its cubes); a bigger one is left out. So a cover builds at
/// most this many AND gates and cubes, and a register at most `MAX_COVERS` of them.
const MAX_COVER_LITS: usize = 64;

/// The fanout stop of the cut (`fanin_stop` of `reconv_cut`): the view reports no fanouts, so it
/// never applies.
const FANIN_STOP: usize = 100;

/// The bits of one chunk of the work inside a register.
const BIT_CHUNK: usize = 32;

/// The points of a node or a cube.
type Pts = [u64; WORDS];

/// The settings of the cover search.
#[derive(Clone, Debug)]
pub(super) struct CoverOpts {
    /// The most variables of a cut, with `q` and `r` (`hold_cover_vars`).
    pub vars: u32,
    /// The constraints `i / alphas` of CPML (`hold_cover_alphas`).
    pub alphas: u32,
    /// The recursion steps of the branch and bound of one bit and constraint
    /// (`hold_cover_steps`).
    pub steps: u32,
    /// The fewest bits of a register a cover has to serve (`min_width`).
    pub min_width: u32,
}

/// What the search counted. Every count is a number of register bits, but `covers_chosen`,
/// `covers_built`, `cover_nodes`, `tasks` and `modules`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverCounts {
    /// The bits the single-node search left without an enable.
    pub missed: u64,
    /// The bits whose data is a constant or a port.
    pub n0: u64,
    /// The bits whose data is the output of another register.
    pub n0s: u64,
    /// The bits whose data does not read the flop.
    pub n1: u64,
    /// The bits whose data reads the flop.
    pub n2: u64,
    /// The bits whose walk ended at its node cap.
    pub nu: u64,
    /// The bits searched (`n2 + nu`).
    pub searched: u64,
    /// The searched bits with no cut (the data is a datapath region node, or the cut is over the
    /// variable cap).
    pub no_cut: u64,
    /// The searched bits that the table could not be made for, or whose cut variable has no word
    /// in the run (also a module with no sequential model): they take part by the proof only.
    pub no_words: u64,
    /// The searched bits whose cut does not hold `q` (it is below a leaf).
    pub q_not_in_cut: u64,
    /// The searched bits with a nonzero hold function.
    pub h0_nonzero: u64,
    /// The bits with at least one cover proved.
    pub bits_with_cover: u64,
    /// The distinct covers that registers chose.
    pub covers_chosen: u64,
    /// The covers built (chosen by at least `min_width` bits in all).
    pub covers_built: u64,
    /// The nodes the build made.
    pub cover_nodes: u64,
    /// The bits that got an enable.
    pub found: u64,
    /// The tasks of the search (whole registers cut by cost).
    pub tasks: u64,
    /// The modules with a searched bit.
    pub modules: u64,
}

impl CoverCounts {
    /// The counts as `(name, value)` rows, the names of the metrics
    /// `synth.clock_gating.hold_cover.<name>`.
    #[must_use]
    pub fn rows(&self) -> Vec<(&'static str, u64)> {
        vec![
            ("missed", self.missed),
            ("class.n0", self.n0),
            ("class.n0s", self.n0s),
            ("class.n1", self.n1),
            ("class.n2", self.n2),
            ("class.nu", self.nu),
            ("searched", self.searched),
            ("no_cut", self.no_cut),
            ("no_words", self.no_words),
            ("q_not_in_cut", self.q_not_in_cut),
            ("h0_nonzero", self.h0_nonzero),
            ("bits_with_cover", self.bits_with_cover),
            ("covers_chosen", self.covers_chosen),
            ("covers_built", self.covers_built),
            ("cover_nodes", self.cover_nodes),
            ("found", self.found),
            ("tasks", self.tasks),
            ("modules", self.modules),
        ]
    }
}

/// What a note of the search counts.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CoverNoteKind {
    /// The hold function over the cut is zero (`SYN1228`).
    ZeroHold,
    /// The branch and bound ended at its step cap (`SYN1230`).
    StepCap,
}

/// One bit that a note counts.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Event {
    pub kind: CoverNoteKind,
    pub bit: Searched,
}

/// The class of a searched bit by its complete walk (see the design page "Clock gating"): the
/// walk enters region nodes and both fanins of an XOR and stops at register outputs, ports and
/// constants only.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Flow {
    /// The data is a constant or a port: no hold.
    N0,
    /// The data is the output of another register: a pipeline bit, not a one-cycle hold.
    N0s,
    /// The walk ends and does not meet `q`: no hold without `q`.
    N1,
    /// The walk meets `q`: the search population.
    N2,
    /// The walk ended at its node cap: unknown.
    Nu,
}

impl Flow {
    /// Whether the data reads the flop: `None` when the walk ended at its cap.
    fn reads_q(self) -> Option<bool> {
        match self {
            Flow::N2 => Some(true),
            Flow::Nu => None,
            _ => Some(false),
        }
    }
}

/// The class of the bit with data `d` and flop output `q`, by a complete walk of at most
/// `COST_WALK` nodes. The data `q` or `!q` itself reads the flop.
fn classify(ir: &BitIr, d: Lit, q: NodeId, stop_at_regions: bool) -> Flow {
    let root = d.node();
    if root == q {
        return Flow::N2;
    }
    match ir.node_kind(root) {
        NodeKind::And | NodeKind::Xor if root.raw() != 0 => {}
        NodeKind::Dff | NodeKind::Latch => return Flow::N0s,
        _ => return Flow::N0,
    }
    let mut seen: craft_core::sorted::SortedSet<NodeId> = craft_core::sorted::SortedSet::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        if seen.len() > COST_WALK {
            return Flow::Nu;
        }
        if n == q {
            return Flow::N2;
        }
        if n.raw() != 0
            && !(stop_at_regions && ir.node_dp_region(n).is_some())
            && matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
        {
            stack.extend(ir.fanins(n).map(Lit::node));
        }
    }
    Flow::N1
}

/// A searched bit with what the search reads of it.
struct BitInfo {
    s: Searched,
    d: Lit,
    q: Lit,
    r: Lit,
    /// The cut variables (nodes) in order, `q` and `r` last when no leaf; none without a cut.
    vars: Option<Vec<u32>>,
}

/// A cover that a register chose, with the bits that it is proved for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Chosen {
    /// The module.
    pub m: u32,
    /// The cubes of literals of the module.
    pub cover: Vec<Vec<Lit>>,
    /// The bits of the register that the cover is proved for, in element order.
    pub bits: Vec<Searched>,
}

/// The result of the search.
#[derive(Debug, Default)]
pub(super) struct Plan {
    /// The counts.
    pub counts: CoverCounts,
    /// The bits the notes count, in task order.
    pub events: Vec<Event>,
    /// What each register chose, in task order.
    pub chosen: Vec<Chosen>,
}

/// A canonical cover: cubes of sorted literals, sorted.
type Canon = Vec<Vec<Lit>>;

fn lits_of(c: &Canon) -> usize {
    c.iter().map(Vec::len).sum()
}

/// The words of the nodes of one module.
struct Words {
    nodes: Vec<u32>,
    pts: Vec<Pts>,
}

impl Words {
    fn get(&self, n: u32) -> Option<&Pts> {
        self.nodes.binary_search(&n).ok().map(|i| &self.pts[i])
    }

    /// The words of a literal.
    fn lit(&self, l: Lit) -> Option<Pts> {
        let mut p = *self.get(l.node().raw())?;
        if l.is_compl() {
            for w in &mut p {
                *w = !*w;
            }
        }
        Some(p)
    }
}

/// The run of module `m` keeping the words of `nodes` (sorted, no repeat). A node that the model
/// does not have gets no words. `None` when the module has no sequential model.
fn leaf_words(
    ir: &BitIr,
    m: u32,
    nodes: &[u32],
    hold: &HoldOpts,
) -> Result<Option<Words>, Diagnostic> {
    let lits: Vec<Lit> = nodes
        .iter()
        .map(|&n| Lit::new(NodeId::new(n), false))
        .collect();
    let mut pts: Vec<Pts> = vec![[0u64; WORDS]; nodes.len()];
    let present = run_lits(ir, BModuleId::new(m), &lits, hold, true, |step, w| {
        let (at, sh) = ((step / 2) as usize, 32 * (step % 2));
        for (p, &v) in pts.iter_mut().zip(w) {
            p[at] |= v << sh;
        }
    })?;
    Ok(present.map(|present| {
        let mut out = Words {
            nodes: Vec::new(),
            pts: Vec::new(),
        };
        for ((&n, p), ok) in nodes.iter().zip(pts).zip(present) {
            if ok {
                out.nodes.push(n);
                out.pts.push(p);
            }
        }
        out
    }))
}

fn pop(p: &[u64]) -> u32 {
    p.iter().map(|w| w.count_ones()).sum()
}

/// The points where cube `c` is 1 and `r` is 0.
fn cube_pts(c: u32, ws: &[&Pts], rmask: &Pts) -> Pts {
    let mut p = *rmask;
    for (v, w) in ws.iter().enumerate() {
        let v = u8::try_from(v).unwrap_or(u8::MAX);
        if c & pos_bit(v) != 0 {
            for (a, b) in p.iter_mut().zip(w.iter()) {
                *a &= b;
            }
        }
        if c & neg_bit(v) != 0 {
            for (a, b) in p.iter_mut().zip(w.iter()) {
                *a &= !b;
            }
        }
    }
    p
}

/// The points of the run where the cubes are 1 and the control is 0.
fn union_pts(cubes: &[u32], ws: &[&Pts], rmask: &Pts) -> Pts {
    let mut mask = [0u64; WORDS];
    for &c in cubes {
        for (a, b) in mask.iter_mut().zip(cube_pts(c, ws, rmask)) {
            *a |= b;
        }
    }
    mask
}

/// The canonical form of a cover over `vars`.
fn canon_of(cubes: &[u32], vars: &[u32]) -> Canon {
    let mut out: Canon = cubes
        .iter()
        .map(|&c| {
            let mut l: Vec<Lit> = Vec::new();
            for (v, &node) in vars.iter().enumerate() {
                let v = u8::try_from(v).unwrap_or(u8::MAX);
                let id = NodeId::new(node);
                if c & pos_bit(v) != 0 {
                    l.push(Lit::new(id, false));
                }
                if c & neg_bit(v) != 0 {
                    l.push(Lit::new(id, true));
                }
            }
            l.sort_unstable();
            l
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Whether the cover `c` is inside `h0` of a bit over `vars`; `None` when a node of the cover is
/// no variable of the bit (the run and the proof decide).
#[allow(
    clippy::many_single_char_names,
    reason = "the cover, the table and its cubes"
)]
fn cover_inside(c: &Canon, vars: &[u32], h0: &Tt) -> Option<bool> {
    let n = h0.num_vars();
    let mut f = Tt::zero(n);
    for cube in c {
        let mut t = Tt::one(n);
        for &l in cube {
            let v = vars.iter().position(|&x| x == l.node().raw())?;
            let x = Tt::var(n, u8::try_from(v).ok()?);
            t = &t & &if l.is_compl() { !x } else { x };
        }
        f = &f | &t;
    }
    Some((&f & &!h0.clone()).is_zero())
}

/// The points of the run where the cover is 1.
fn cover_pts(c: &Canon, words: &Words) -> Option<Pts> {
    let mut out = [0u64; WORDS];
    for cube in c {
        let mut t = [!0u64; WORDS];
        for &l in cube {
            let w = words.lit(l)?;
            for (a, b) in t.iter_mut().zip(w) {
                *a &= b;
            }
        }
        for (a, b) in out.iter_mut().zip(t) {
            *a |= b;
        }
    }
    Some(out)
}

/// The points of the run where the control of `b` is off.
fn off_pts(b: &BitInfo, words: &Words) -> Option<Pts> {
    if b.r == Lit::FALSE {
        return Some([!0u64; WORDS]);
    }
    let mut p = words.lit(b.r)?;
    for w in &mut p {
        *w = !*w;
    }
    Some(p)
}

/// Whether a point of the run has the cover on, the control off and `d != q` for bit `b`: the
/// cover is no hold of the bit.
fn refuted_by_run(cover: &Pts, b: &BitInfo, words: &Words) -> bool {
    let (Some(off), Some(d), Some(q)) = (off_pts(b, words), words.lit(b.d), words.lit(b.q)) else {
        return false;
    };
    (0..WORDS).any(|i| cover[i] & off[i] & (d[i] ^ q[i]) != 0)
}

/// The cut of one bit.
fn cut_of(
    view: &BitView<'_, impl Fn(u32) -> u32>,
    b: &BitInfo,
    opts: &CoverOpts,
) -> Option<Vec<u32>> {
    let has_r = b.r.node().raw() != 0;
    let size_max = (opts.vars as usize).saturating_sub(1 + usize::from(has_r));
    let mut vars = reconv_cut(view, b.d.node().raw(), size_max, FANIN_STOP)?;
    vars.retain(|&l| l != 0);
    if !vars.contains(&b.q.node().raw()) {
        vars.push(b.q.node().raw());
    }
    if has_r && !vars.contains(&b.r.node().raw()) {
        vars.push(b.r.node().raw());
    }
    (vars.len() <= (opts.vars as usize).min(MAX_VARS as usize)).then_some(vars)
}

/// The result of the walk and the cut for the bits of a task.
#[derive(Default)]
struct Zero {
    flows: Vec<Flow>,
    cuts: Vec<Option<Vec<u32>>>,
    no_cut: u64,
    q_not_in_cut: u64,
}

fn phase0(
    ir: &BitIr,
    bits: &[Searched],
    opts: &CoverOpts,
    fault: Option<ClockGateFault>,
) -> Result<Zero, Diagnostic> {
    let infos: Vec<BitInfo> = bits.iter().map(|s| info_of(ir, *s)).collect();
    let m = BModuleId::new(bits[0].m);
    let roots: Vec<Lit> = infos.iter().flat_map(|b| [b.d, b.q, b.r]).collect();
    let cone = ConeSim::new(ir, m, &roots)?;
    let ix = cone.index();
    let level = levels(ir, ix);
    let lv = |n: u32| ix.get(NodeId::new(n)).map_or(0, |k| level[k]);
    let stop = fault == Some(ClockGateFault::CoverWalkStopsAtRegion);
    let mut z = Zero::default();
    for b in &infos {
        let flow = classify(ir, b.d, b.q.node(), stop);
        z.flows.push(flow);
        let take = flow.reads_q() != Some(false) || fault == Some(ClockGateFault::CoverSearchAll);
        if !take {
            z.cuts.push(None);
            continue;
        }
        let view = if fault == Some(ClockGateFault::CoverCrossRegion) {
            BitView::new(ir, lv).through_regions()
        } else {
            BitView::new(ir, lv)
        };
        let cut = cut_of(&view, b, opts);
        match &cut {
            None => z.no_cut += 1,
            Some(v) => z.q_not_in_cut += u64::from(!v.contains(&b.q.node().raw())),
        }
        z.cuts.push(cut);
    }
    Ok(z)
}

fn info_of(ir: &BitIr, s: Searched) -> BitInfo {
    let info = ir.seq_info(s.seq);
    BitInfo {
        s,
        d: info.data,
        q: Lit::new(s.node, false),
        r: info.sync_ctrl.map_or(Lit::FALSE, |(r, _)| r),
        vars: None,
    }
}

/// The hold function `H0` of a bit over its cut: `d == q` with the synchronous control at 0.
/// Returns it with the number of variables and the variable of the flop.
fn hold_table(
    ir: &BitIr,
    b: &BitInfo,
    vars: &[u32],
    fault: Option<ClockGateFault>,
) -> Option<(Tt, u8, u8)> {
    let view = BitView::new(ir, |_| 0).through_regions();
    let mut dt = cone_truth(&view, b.d.node().raw(), vars);
    if b.d.is_compl() {
        dt = !dt;
    }
    let n = u8::try_from(vars.len()).ok()?;
    let qv = u8::try_from(vars.iter().position(|&v| v == b.q.node().raw())?).ok()?;
    let mut h = !(&dt ^ &Tt::var(n, qv));
    if b.r.node().raw() != 0 {
        let ri = vars.iter().position(|&v| v == b.r.node().raw())?;
        if fault != Some(ClockGateFault::CoverCarryReset) {
            h = h.cofactor(u8::try_from(ri).ok()?, b.r.is_compl());
        }
    } else if b.r == Lit::TRUE {
        h = Tt::zero(n);
    }
    Some((h, n, qv))
}

/// The primes of a bit with their points, in the order of the tie break of CPML: the cubes of the
/// ISOP of `h` and of the consensus (`h` with the flop quantified away), the ones that do not
/// read the flop first, so the cover that every bit of a register can share wins a tie. At most
/// `MAX_PRIMES`, the ones with the most points per literal.
fn primes_of(
    (h, consensus): (&Tt, &Tt),
    (n, qv): (u8, u8),
    (ws, rmask): (&[&Pts], &Pts),
    fault: Option<ClockGateFault>,
) -> Option<Vec<(u32, Pts)>> {
    let mut cubes: Vec<u32> = Vec::new();
    let sources: &[&Tt] = if fault == Some(ClockGateFault::CoverNoConsensus) {
        &[h]
    } else {
        &[h, consensus]
    };
    for t in sources {
        let c = isop(t, false)?;
        if !c.complemented {
            cubes.extend(c.cubes);
        }
    }
    cubes.retain(|&c| c != 0);
    let qmask = pos_bit(qv) | neg_bit(qv);
    if fault == Some(ClockGateFault::CoverPosOnly) {
        cubes.retain(|&c| (0..n).all(|v| c & neg_bit(v) == 0));
    }
    let order = |c: u32| (c & qmask != 0, c);
    cubes.sort_unstable_by_key(|&c| order(c));
    cubes.dedup();
    let mut scored: Vec<(u32, Pts)> = cubes.iter().map(|&c| (c, cube_pts(c, ws, rmask))).collect();
    if scored.len() > MAX_PRIMES {
        scored.sort_by(|a, b| {
            let ra = u64::from(pop(&a.1)) * u64::from(b.0.count_ones().max(1));
            let rb = u64::from(pop(&b.1)) * u64::from(a.0.count_ones().max(1));
            rb.cmp(&ra).then(a.0.cmp(&b.0))
        });
        scored.truncate(MAX_PRIMES);
        scored.sort_by_key(|x| order(x.0));
    }
    Some(scored)
}

/// What one bit contributes: its table and its covers.
struct BitRes {
    vars: Vec<u32>,
    h0: Tt,
    covers: Vec<Canon>,
}

/// What a chunk of bits counted.
#[derive(Default)]
struct Local {
    counts: CoverCounts,
    events: Vec<Event>,
}

/// The covers of one bit. `None` when the bit has no table or no words (counted).
fn bit_covers(
    ir: &BitIr,
    words: &Words,
    b: &BitInfo,
    opts: &CoverOpts,
    fault: Option<ClockGateFault>,
    out: &mut Local,
) -> Option<BitRes> {
    let vars = b.vars.as_ref()?;
    let Some((h, n, qv)) = hold_table(ir, b, vars, fault) else {
        out.counts.no_words += 1;
        return None;
    };
    let mut res = BitRes {
        vars: vars.clone(),
        h0: h.clone(),
        covers: Vec::new(),
    };
    if h.is_zero() {
        out.events.push(Event {
            kind: CoverNoteKind::ZeroHold,
            bit: b.s,
        });
        return Some(res);
    }
    out.counts.h0_nonzero += 1;
    let ws: Option<Vec<&Pts>> = vars.iter().map(|&v| words.get(v)).collect();
    let rmask = off_pts(b, words);
    let (Some(ws), Some(rmask)) = (ws, rmask) else {
        out.counts.no_words += 1;
        return None;
    };
    let consensus = &h.cofactor(qv, false) & &h.cofactor(qv, true);
    let scored = primes_of((&h, &consensus), (n, qv), (&ws, &rmask), fault)?;
    let primes: Vec<Prime> = scored
        .iter()
        .map(|(c, p)| Prime {
            lits: c.count_ones(),
            pts: p.to_vec(),
        })
        .collect();
    let mut all = vec![0u64; WORDS];
    for p in &primes {
        for (a, x) in all.iter_mut().zip(&p.pts) {
            *a |= x;
        }
    }
    let total = pop(&all);
    let skip_ones = fault == Some(ClockGateFault::CoverSkipOnes);
    if total == 0 && !skip_ones {
        return Some(res);
    }
    let mut seen: BTreeSet<Canon> = BTreeSet::new();
    let mut add = |res: &mut BitRes, cubes: &[u32]| {
        if cubes.is_empty() || (pop(&union_pts(cubes, &ws, &rmask)) == 0 && !skip_ones) {
            return;
        }
        let canon = canon_of(cubes, vars);
        if lits_of(&canon) <= MAX_COVER_LITS && seen.insert(canon.clone()) {
            res.covers.push(canon);
        }
    };
    let mut capped = false;
    for i in 1..=opts.alphas {
        let min = (i * total).div_ceil(opts.alphas);
        let (sel, hit) = cpml(&primes, min, opts.steps);
        capped |= hit;
        let fcubes: Vec<u32> = sel.iter().map(|&j| scored[j].0).collect();
        let mut best = fcubes.clone();
        if let Some(g) = isop_between(&cover_function(&fcubes, n), &h) {
            let lits = |c: &[u32]| c.iter().map(|x| x.count_ones()).sum::<u32>();
            if lits(&g.cubes) < lits(&fcubes) && !g.cubes.contains(&0) {
                best = g.cubes;
            }
        }
        add(&mut res, &best);
    }
    // The consensus alone: the largest cover that reads no flop of its own, which every bit of a
    // register can share.
    if fault != Some(ClockGateFault::CoverNoConsensus)
        && !consensus.is_zero()
        && let Some(c) = isop(&consensus, false)
        && !c.complemented
        && !c.cubes.contains(&0)
    {
        add(&mut res, &c.cubes);
    }
    if capped {
        out.events.push(Event {
            kind: CoverNoteKind::StepCap,
            bit: b.s,
        });
    }
    Some(res)
}

/// The distinct covers of the bits of a register: the ones that most bits produced first, then
/// fewest literals, at most `MAX_COVERS`.
fn distinct_covers(res: &[Option<BitRes>]) -> Vec<Canon> {
    let mut produced: BTreeMap<Canon, usize> = BTreeMap::new();
    for r in res.iter().flatten() {
        for c in &r.covers {
            *produced.entry(c.clone()).or_default() += 1;
        }
    }
    let mut cands: Vec<(Canon, usize)> = produced.into_iter().collect();
    cands.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then(lits_of(&a.0).cmp(&lits_of(&b.0)))
            .then(a.0.cmp(&b.0))
    });
    cands.truncate(MAX_COVERS);
    cands.into_iter().map(|c| c.0).collect()
}

/// For a bit, what the check says of each cover: `Some(true)` inside the table, `Some(false)`
/// outside it or refuted by the run, `None` for the proof to decide.
type Status = Vec<Option<bool>>;

/// The proofs of the kept covers for a chunk of bits of one module, on one solver: for each bit
/// the covers (indexes) that hold for it. A cover that the check refuted is not asked. The fault
/// `take_unproved` takes every cover the check did not refute without the proof.
fn prove_chunk(
    ir: &BitIr,
    bits: &[BitInfo],
    (covers, kept, status): (&[Canon], &[usize], &[Status]),
    hold: &HoldOpts,
    job: &Job,
) -> Result<Vec<Vec<usize>>, Diagnostic> {
    let mut sat = SatCone::new(ir, BModuleId::new(bits[0].s.m));
    let job = job.child(None);
    let mut rows: Vec<Vec<usize>> = Vec::with_capacity(bits.len());
    for (b, st) in bits.iter().zip(status) {
        let mut ok = Vec::new();
        for &i in kept {
            if st[i] == Some(false) {
                continue;
            }
            let holds = hold.fault == Some(ClockGateFault::TakeUnproved)
                || sat.prove_cover_hold(&covers[i], (b.d, b.q, b.r), hold.prove.budget, &job)?
                    == Verdict::Holds;
            if holds {
                ok.push(i);
            }
        }
        rows.push(ok);
    }
    Ok(rows)
}

/// What one register gives back.
#[derive(Default)]
struct RegOut {
    local: Local,
    chosen: Option<Chosen>,
}

/// One register: the covers of its bits, their check, the proofs and the choice.
fn register(
    ir: &BitIr,
    words: Option<&Words>,
    bits: &[BitInfo],
    reg_size: usize,
    (opts, hold): (&CoverOpts, &HoldOpts),
    job: &Job,
) -> Result<RegOut, Diagnostic> {
    let fault = hold.fault;
    let mut out = RegOut::default();
    let Some(words) = words else {
        out.local.counts.no_words += bits.len() as u64;
        return Ok(out);
    };
    let chunks: Vec<&[BitInfo]> = bits.chunks(BIT_CHUNK).collect();
    // The covers of each bit.
    let made = try_map(&chunks, |_, chunk| {
        let mut local = Local::default();
        let res: Vec<Option<BitRes>> = chunk
            .iter()
            .map(|b| bit_covers(ir, words, b, opts, fault, &mut local))
            .collect();
        Ok((res, local))
    })?;
    let mut res: Vec<Option<BitRes>> = Vec::with_capacity(bits.len());
    for (r, l) in made {
        res.extend(r);
        out.local.counts.no_words += l.counts.no_words;
        out.local.counts.h0_nonzero += l.counts.h0_nonzero;
        out.local.events.extend(l.events);
    }
    let covers = distinct_covers(&res);
    if covers.is_empty() {
        return Ok(out);
    }
    let cwords: Vec<Option<Pts>> = covers.iter().map(|c| cover_pts(c, words)).collect();
    // The check of each cover on each bit: Some(true) inside the table, Some(false) outside the
    // table or refuted by a point of the run, None for the proof to decide.
    let pairs: Vec<(&[BitInfo], &[Option<BitRes>])> = chunks
        .iter()
        .zip(res.chunks(BIT_CHUNK))
        .map(|(c, r)| (*c, r))
        .collect();
    let status: Vec<Vec<Vec<Option<bool>>>> = try_map(&pairs, |_, (chunk, rs)| {
        Ok(chunk
            .iter()
            .zip(rs.iter())
            .map(|(b, r)| {
                covers
                    .iter()
                    .zip(&cwords)
                    .map(|(c, cw)| {
                        let table = r.as_ref().and_then(|r| cover_inside(c, &r.vars, &r.h0));
                        match (table, cw) {
                            (None, Some(cw)) if refuted_by_run(cw, b, words) => Some(false),
                            (t, _) => t,
                        }
                    })
                    .collect()
            })
            .collect())
    })?;
    let status: Vec<Vec<Option<bool>>> = status.into_iter().flatten().collect();
    let mut kept: Vec<usize> = Vec::new();
    for i in 0..covers.len() {
        let pass = status.iter().filter(|s| s[i] == Some(true)).count();
        let open = status.iter().filter(|s| s[i].is_none()).count();
        if pass >= 1 && pass + open >= opts.min_width as usize {
            kept.push(i);
        }
    }
    // The proofs, by chunks of bits, a solver for each.
    let starts: Vec<usize> = (0..bits.len()).step_by(BIT_CHUNK).collect();
    let proved = try_map(&starts, |_, &lo| {
        let hi = (lo + BIT_CHUNK).min(bits.len());
        prove_chunk(
            ir,
            &bits[lo..hi],
            (&covers, &kept, &status[lo..hi]),
            hold,
            job,
        )
    })?;
    let proved: Vec<Vec<usize>> = proved.into_iter().flatten().collect();
    out.local.counts.bits_with_cover += proved.iter().filter(|p| !p.is_empty()).count() as u64;
    out.chosen = choose_cover(
        bits,
        words,
        &Candidates {
            covers: &covers,
            words: &cwords,
            kept: &kept,
            proved: &proved,
        },
        (reg_size, fault),
    );
    Ok(out)
}

/// The covers of a register with what is known of them.
struct Candidates<'a> {
    covers: &'a [Canon],
    words: &'a [Option<Pts>],
    kept: &'a [usize],
    /// For each bit, the covers proved for it.
    proved: &'a [Vec<usize>],
}

/// The choice: the cover proved for most bits, then with most ones in the words, then fewest
/// literals, then the order. A cover with no one is never chosen.
fn choose_cover(
    bits: &[BitInfo],
    words: &Words,
    c: &Candidates<'_>,
    (reg_size, fault): (usize, Option<ClockGateFault>),
) -> Option<Chosen> {
    let mut best: Option<(usize, u32, usize, usize)> = None;
    for &i in c.kept {
        let on: Vec<usize> = (0..bits.len())
            .filter(|&j| c.proved[j].contains(&i))
            .collect();
        if on.is_empty() {
            continue;
        }
        let ones = c.words[i]
            .zip(off_pts(&bits[on[0]], words))
            .map_or(0, |(cw, off)| {
                (0..WORDS)
                    .map(|w| (cw[w] & off[w]).count_ones())
                    .sum::<u32>()
            });
        if ones == 0 && fault != Some(ClockGateFault::CoverSkipOnes) {
            continue;
        }
        let key = (
            on.len(),
            ones,
            usize::MAX - lits_of(&c.covers[i]),
            usize::MAX - i,
        );
        if best.is_none_or(|b| key > b) {
            best = Some(key);
        }
    }
    let (_, _, _, inv) = best?;
    let i = usize::MAX - inv;
    let on: Vec<Searched> = (0..bits.len())
        .filter(|&j| c.proved[j].contains(&i))
        .map(|j| bits[j].s)
        .collect();
    (fault != Some(ClockGateFault::CoverRegisterAnd) || on.len() == reg_size).then(|| Chosen {
        m: bits[0].s.m,
        cover: c.covers[i].clone(),
        bits: on,
    })
}

/// The cost of a task: the cones times the words of a table, and for each bit the steps of CPML
/// and the checks and proofs of at most `MAX_COVERS` covers. Linear in the bits of the task.
fn task_cost(t: &Task, opts: &CoverOpts) -> u64 {
    let width = (t.to - t.from) as u64;
    let steps = u64::from(opts.alphas) * u64::from(opts.steps) / 64;
    t.cost * WORDS as u64 + width * (steps + MAX_COVERS as u64 * (WORDS as u64 + 8)) + 1
}

/// The run of each module with a searched bit: the words of its variables and controls, and the
/// number of modules. A module with no sequential model has none.
fn module_words(
    ir: &BitIr,
    bits: &[BitInfo],
    hold: &HoldOpts,
) -> Result<(BTreeMap<u32, Words>, u64), Diagnostic> {
    let mut modules: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for b in bits {
        let e = modules.entry(b.s.m).or_default();
        if let Some(v) = &b.vars {
            e.extend(v.iter().copied());
        }
        e.extend([b.d.node().raw(), b.q.node().raw()]);
        if b.r.node().raw() != 0 {
            e.insert(b.r.node().raw());
        }
        e.remove(&0);
    }
    let count = modules.len() as u64;
    let list: Vec<(u32, Vec<u32>)> = modules
        .into_iter()
        .map(|(m, set)| (m, set.into_iter().collect()))
        .collect();
    let ran = try_map(&list, |_, (m, nodes)| leaf_words(ir, *m, nodes, hold))?;
    let words: BTreeMap<u32, Words> = list
        .iter()
        .zip(ran)
        .filter_map(|((m, _), w)| w.map(|w| (*m, w)))
        .collect();
    Ok((words, count))
}

/// The search over the bits the single-node search left (`missed`, sorted by module and
/// element): the classes, the cuts, the words, the covers, their check and proof and the choice
/// of each register. Read-only on `ir`.
///
/// # Errors
/// The errors of the cones, of the run and of the proofs.
pub(super) fn plan(
    ir: &BitIr,
    missed: &[Searched],
    opts: &CoverOpts,
    hold: &HoldOpts,
    job: &Job,
) -> Result<Plan, Diagnostic> {
    let fault = hold.fault;
    let mut plan = Plan::default();
    plan.counts.missed = missed.len() as u64;
    if missed.is_empty() {
        return Ok(plan);
    }
    // Phase 0: the class and the cut of each bit.
    let tasks0 = cut_tasks(ir, missed)?;
    let zeros = try_map_costed(
        &tasks0,
        |t| t.cost,
        |_, t| phase0(ir, &missed[t.from..t.to], opts, fault),
    )?;
    let mut bits: Vec<BitInfo> = Vec::new();
    let mut at = 0;
    for z in zeros {
        plan.counts.no_cut += z.no_cut;
        plan.counts.q_not_in_cut += z.q_not_in_cut;
        for (flow, cut) in z.flows.into_iter().zip(z.cuts) {
            let c = &mut plan.counts;
            match flow {
                Flow::N0 => c.n0 += 1,
                Flow::N0s => c.n0s += 1,
                Flow::N1 => c.n1 += 1,
                Flow::N2 => c.n2 += 1,
                Flow::Nu => c.nu += 1,
            }
            let s = missed[at];
            at += 1;
            if flow.reads_q() != Some(false) || fault == Some(ClockGateFault::CoverSearchAll) {
                let mut b = info_of(ir, s);
                b.vars = cut;
                bits.push(b);
            }
        }
    }
    plan.counts.searched = plan.counts.n2 + plan.counts.nu;
    if bits.is_empty() {
        return Ok(plan);
    }
    let (words, modules) = module_words(ir, &bits, hold)?;
    plan.counts.modules = modules;
    // The registers: whole registers in tasks, cut by cost.
    let searched: Vec<Searched> = bits.iter().map(|b| b.s).collect();
    let tasks = cut_tasks(ir, &searched)?;
    plan.counts.tasks = tasks.len() as u64;
    let sizes = register_sizes(ir, missed, fault);
    let done = try_map_costed(
        &tasks,
        |t| task_cost(t, opts),
        |_, t| {
            let slice = &bits[t.from..t.to];
            let mine = words.get(&slice[0].s.m);
            let mut regs: Vec<RegOut> = Vec::new();
            let mut from = 0;
            while from < slice.len() {
                let name = register_of(ir, slice[from].s.seq);
                let to = from
                    + slice[from..]
                        .iter()
                        .take_while(|b| register_of(ir, b.s.seq) == name)
                        .count();
                let size = sizes
                    .get(&(slice[from].s.m, name.to_owned()))
                    .copied()
                    .unwrap_or(to - from);
                regs.push(register(
                    ir,
                    mine,
                    &slice[from..to],
                    size,
                    (opts, hold),
                    job,
                )?);
                from = to;
            }
            Ok(regs)
        },
    )?;
    for out in done.into_iter().flatten() {
        let c = &mut plan.counts;
        c.no_words += out.local.counts.no_words;
        c.h0_nonzero += out.local.counts.h0_nonzero;
        c.bits_with_cover += out.local.counts.bits_with_cover;
        plan.events.extend(out.local.events);
        plan.chosen.extend(out.chosen);
    }
    Ok(plan)
}

/// The bits of each register among the missed bits (only the fault `CoverRegisterAnd` reads it).
fn register_sizes(
    ir: &BitIr,
    missed: &[Searched],
    fault: Option<ClockGateFault>,
) -> BTreeMap<(u32, String), usize> {
    let mut sizes = BTreeMap::new();
    if fault == Some(ClockGateFault::CoverRegisterAnd) {
        for s in missed {
            *sizes
                .entry((s.m, register_of(ir, s.seq).to_owned()))
                .or_default() += 1;
        }
    }
    sizes
}
