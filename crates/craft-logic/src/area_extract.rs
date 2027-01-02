//! The area cover and the extraction of common divisors on the logic without a region tag: the
//! command `fx` of the stage `logic_opt`.
//!
//! **A round** on the job of a unit: the area-oriented cover by cuts of four leaves
//! (`area_cover.rs`), each node of the cover as an irredundant sum of products
//! ([`crate::isop`]), the fast extraction of common divisors across the nodes (`fx.rs`),
//! then every node factored ([`crate::factor`]) and made as hashed AND gates, and one `dc2`
//! ([`crate::dar::dc2_in`]) on the result. A round is kept only when it has fewer AND gates than
//! the job it started from; the first round that is not kept ends the unit, and at most
//! [`AreaExtractParams::rounds`] rounds run. A unit with no kept round is left as it is.
//!
//! **Units.** The driver is the one of `dc2` ([`crate::dc2_units`]): connected components of the
//! AND gates that are not frozen, cut out as jobs, run in parallel and written back in unit
//! order. A unit of this command holds only gates without a region tag: a gate of an arithmetic
//! or array region is a boundary, so the regions are left as they are.
//!
//! **Parallel and serial parts.** The units run in parallel. Inside a unit the cut sets of the
//! cover are made level by level in parallel and the extraction part by part in parallel; the
//! area recovery of the cover, the extraction inside a part, the construction of the AND gates
//! and `dc2` are serial (see the three modules). The write back is the serial write of the unit
//! driver. The result is the same at any thread count.
//!
//! **Cost.** In proportion to the gates of the units; a unit holds its job, the cut store, the
//! network of sums of products and the scratch session of `dc2`, so the peak is the threads
//! times the largest unit.

#![allow(
    clippy::cast_possible_truncation,
    reason = "variables and gates of one job are counted in u32"
)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_aiger::Aig;
use craft_kernel::Job;

use crate::area_cover::{Lut, Plain, area_cover};
use crate::dar::{Dc2Params, dc2_in};
use crate::dc_resub::{DcFaults, DcParams, DcStats, LutNet, LutNode, dc_resub};
use crate::dc2_units::{CHUNK_COST, Dc2Error, Dc2Stats, UnitRun, par_units_with};
use crate::factor::factor;
use crate::fx::{PART_NODES, SopNet, SopNode, fast_extract};
use crate::isop::{Cube, isop, neg_bit, pos_bit};
use crate::net::NetError;
use crate::plain::{Builder, ReadFaults, abc_read_order, aig_of, open_job};
use crate::storage::{Faults, Storage};
use crate::tt::Tt;

/// The parameters of the command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AreaExtractParams {
    /// The most rounds of a unit.
    pub rounds: u32,
    /// The resubstitution with don't cares on the nodes of the cover (`dc_resub.rs`), before
    /// the extraction: its parameters, or `None` for a round without it.
    pub dc: Option<DcParams>,
}

impl Default for AreaExtractParams {
    fn default() -> AreaExtractParams {
        AreaExtractParams {
            rounds: 3,
            dc: Some(DcParams::default()),
        }
    }
}

/// What a run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AreaExtractStats {
    /// The units, as the driver counts them.
    pub units: Dc2Stats,
    /// The rounds that were kept, over all units.
    pub rounds_kept: u64,
    /// The rounds that were not kept (at most one for each unit).
    pub rounds_dropped: u64,
    /// The nodes of the covers of all rounds.
    pub cover_nodes: u64,
    /// The divisors extracted in all rounds.
    pub divisors: u64,
    /// The AND gates of the units that kept a round, before.
    pub ands_before: u64,
    /// The AND gates of the same units after their last kept round.
    pub ands_after: u64,
    /// The resubstitution with don't cares, over all rounds.
    pub dc: DcStats,
}

/// A unit below this many gates is left as it is: nothing can be shared in it.
const MIN_GATES: usize = 3;

/// The most variables of a node that is factored; a node with more is made as the sum of its
/// cubes ([`factor`] holds a cube in 32 bits).
const MAX_FACTOR_VARS: usize = 15;

#[derive(Default)]
struct Counters {
    kept: AtomicU64,
    dropped: AtomicU64,
    cover_nodes: AtomicU64,
    divisors: AtomicU64,
    before: AtomicU64,
    after: AtomicU64,
    dc: Mutex<DcStats>,
}

/// The cover as a network of nodes over variables: the inputs of the job, then the nodes of
/// the cover in their order.
fn lut_net(net: &Plain, luts: &[Lut]) -> LutNet {
    let n_in = net.n_in();
    // the variable of a node of the job: an input, or the node of the cover with this root
    let var = |node: u32| -> u32 {
        if node <= n_in {
            node - 1
        } else {
            n_in + luts.partition_point(|l| l.root < node) as u32
        }
    };
    let nodes = luts
        .iter()
        .map(|l| {
            let fanins: Vec<u32> = l.leaves().iter().map(|&x| var(x)).collect();
            LutNode::new(&fanins, l.tt)
        })
        .collect();
    let outs = net
        .outs()
        .iter()
        .map(|o| {
            if o.node() == 0 {
                Err(o.is_compl())
            } else {
                Ok(2 * var(o.node()) + u32::from(o.is_compl()))
            }
        })
        .collect();
    LutNet { n_in, nodes, outs }
}

/// The network as sums of products: each node as an irredundant sum of products of its fanins,
/// in the cheaper of the two polarities. An error when the sum of products of a node cannot be
/// made: the round then fails, no node is given another function.
fn sop_of(net: &LutNet) -> Result<SopNet, String> {
    let nodes = net
        .nodes
        .iter()
        .enumerate()
        .map(|(k, l)| {
            let n = l.fanins().len() as u8;
            let f = Tt::from_u64(n, u64::from(l.tt));
            // four variables: the cover always fits the memory of the ISOP
            let r = isop(&f, true)
                .ok_or_else(|| format!("no sum of products for node {k} of the cover"))?;
            let cubes = r
                .cubes
                .iter()
                .map(|&c| {
                    let mut cube: Vec<u32> = Vec::new();
                    for (i, &leaf) in l.fanins().iter().enumerate() {
                        if c & pos_bit(i as u8) != 0 {
                            cube.push(2 * leaf);
                        }
                        if c & neg_bit(i as u8) != 0 {
                            cube.push(2 * leaf + 1);
                        }
                    }
                    cube.sort_unstable();
                    cube
                })
                .collect();
            Ok(SopNode {
                cubes,
                compl: r.complemented,
            })
        })
        .collect::<Result<Vec<SopNode>, String>>()?;
    Ok(SopNet {
        n_in: net.n_in,
        nodes,
    })
}

/// The AND of `lits` as a balanced tree.
fn and_all(b: &mut Builder, lits: &[u32]) -> u32 {
    match lits {
        [] => 1,
        [l] => *l,
        _ => {
            let (lo, hi) = lits.split_at(lits.len() / 2);
            let (x, y) = (and_all(b, lo), and_all(b, hi));
            b.and(x, y)
        }
    }
}

/// The gates of one node over the literals `lit_of` of its variables: the factored form of its
/// cubes, or the plain sum of them for a node with too many variables.
fn build_node(b: &mut Builder, node: &SopNode, lit_of: &[u32]) -> u32 {
    let at = |l: u32| lit_of[(l >> 1) as usize] ^ (l & 1);
    let out = if node.cubes.is_empty() {
        0
    } else if node.cubes.iter().any(Vec::is_empty) {
        1
    } else {
        let mut vars: Vec<u32> = node.cubes.iter().flatten().map(|&l| l >> 1).collect();
        vars.sort_unstable();
        vars.dedup();
        if vars.len() <= MAX_FACTOR_VARS {
            let cover: Vec<Cube> = node
                .cubes
                .iter()
                .map(|c| {
                    c.iter().fold(0, |m, &l| {
                        let i = vars.binary_search(&(l >> 1)).unwrap_or(0) as u8;
                        m | if l & 1 == 0 { pos_bit(i) } else { neg_bit(i) }
                    })
                })
                .collect();
            // `factor` needs a cover in which no cube contains another: the ISOP gives one and
            // every step of the extraction keeps it
            debug_assert!(
                cover
                    .iter()
                    .enumerate()
                    .all(|(i, a)| cover.iter().enumerate().all(|(j, b)| i == j || a & b != *a)),
                "a cube of the node contains another"
            );
            let g = factor(&cover, false, vars.len() as u8);
            let mut val: Vec<u32> = vars.iter().map(|&v| lit_of[v as usize]).collect();
            for [x, y] in &g.nodes {
                let (x, y) = (
                    val[x.node as usize] ^ u32::from(x.compl),
                    val[y.node as usize] ^ u32::from(y.compl),
                );
                val.push(b.and(x, y));
            }
            if g.konst {
                u32::from(!g.root.compl)
            } else {
                val[g.root.node as usize] ^ u32::from(g.root.compl)
            }
        } else {
            let terms: Vec<u32> = node
                .cubes
                .iter()
                .map(|c| {
                    let lits: Vec<u32> = c.iter().map(|&l| at(l)).collect();
                    and_all(b, &lits) ^ 1
                })
                .collect();
            and_all(b, &terms) ^ 1
        }
    };
    out ^ u32::from(node.compl)
}

/// The network as hashed AND gates: the nodes the outputs read, each after the nodes it reads.
fn aig_of_sops(net: &SopNet, outs: &[Result<u32, bool>]) -> Result<Aig, NetError> {
    const UNSET: u32 = u32::MAX;
    let n_in = net.n_in;
    let mut b = Builder::new(n_in);
    let mut lit_of: Vec<u32> = (0..n_in).map(|i| 2 * (1 + i)).collect();
    lit_of.resize(n_in as usize + net.nodes.len(), UNSET);
    let mut stack: Vec<(u32, bool)> = Vec::new();
    for o in outs.iter().flatten() {
        stack.push((o >> 1, false));
        while let Some((v, ready)) = stack.pop() {
            if lit_of[v as usize] != UNSET {
                continue;
            }
            let node = &net.nodes[(v - n_in) as usize];
            if ready {
                lit_of[v as usize] = build_node(&mut b, node, &lit_of);
            } else {
                stack.push((v, true));
                for &l in node.cubes.iter().flatten() {
                    if lit_of[(l >> 1) as usize] == UNSET {
                        stack.push((l >> 1, false));
                    }
                }
            }
        }
    }
    let outputs = outs
        .iter()
        .map(|o| match *o {
            Ok(l) => lit_of[(l >> 1) as usize] ^ (l & 1),
            Err(v) => u32::from(v),
        })
        .collect();
    b.finish(outputs)
}

/// What one round made: the answer, the nodes of the cover, the divisors and the counts of
/// the resubstitution.
struct Round {
    answer: Aig,
    luts: u64,
    divisors: u64,
    dc: DcStats,
}

/// One round on the job `cur` (in the order of a strashed model).
fn round(
    cur: &Aig,
    dc: Option<&DcParams>,
    faults: Faults,
    part_nodes: usize,
    job: &Job,
) -> Result<Round, RoundError> {
    let text = |e: NetError| RoundError::Step(e.0);
    let plain = Plain::from_aig(cur).map_err(text)?;
    let luts = area_cover(&plain, faults.area_cover_first_cut);
    let mut net = lut_net(&plain, &luts);
    let mut dc_stats = DcStats::default();
    if let Some(p) = dc {
        let f = DcFaults {
            takes_refuted: faults.fx_dc_takes_refuted,
            takes_open: faults.fx_dc_takes_open,
            stale_not_checked: faults.fx_dc_stale_not_checked,
            keeps_any: faults.fx_dc_keeps_any,
        };
        dc_stats = dc_resub(&mut net, p, f, job).map_err(RoundError::Job)?;
    }
    let mut sops = sop_of(&net).map_err(RoundError::Step)?;
    let fx = fast_extract(&mut sops, faults.fx_least_divisor, part_nodes);
    let built = aig_of_sops(&sops, &net.outs).map_err(text)?;
    let mut session = open_job(&built, Faults::default(), ReadFaults::default())
        .map_err(|e| RoundError::Step(e.to_string()))?;
    dc2_in(&mut session, Dc2Params::default());
    let answer = aig_of(&session).map_err(text)?;
    Ok(Round {
        answer,
        luts: luts.len() as u64,
        divisors: fx.divisors,
        dc: dc_stats,
    })
}

/// Why a round failed: the job, or a step with its text.
enum RoundError {
    Job(craft_api::diag::Diagnostic),
    Step(String),
}

/// The rounds of one unit: the answer of the last kept round, `None` when no round was kept.
fn run_job(
    aig: &Aig,
    params: AreaExtractParams,
    k: u32,
    faults: Faults,
    part_nodes: usize,
    job: &Job,
    n: &Counters,
) -> Result<Option<Aig>, Dc2Error> {
    let fail = |message: String| Dc2Error::Unit { unit: k, message };
    let round_fail = |e: RoundError| match e {
        RoundError::Job(d) => Dc2Error::Job(d),
        RoundError::Step(message) => Dc2Error::Unit { unit: k, message },
    };
    if aig.ands.len() < MIN_GATES {
        return Ok(None);
    }
    let mut cur = abc_read_order(aig).map_err(|e| fail(e.0))?;
    let before = cur.ands.len() as u64;
    let mut kept = 0;
    for _ in 0..params.rounds {
        job.check()?;
        let r = round(&cur, params.dc.as_ref(), faults, part_nodes, job).map_err(round_fail)?;
        n.cover_nodes.fetch_add(r.luts, Ordering::Relaxed);
        n.divisors.fetch_add(r.divisors, Ordering::Relaxed);
        if let Ok(mut dc) = n.dc.lock() {
            dc.add(&r.dc);
        }
        let next = r.answer;
        if next.ands.len() < cur.ands.len() || faults.fx_keeps_any_round {
            cur = next;
            kept += 1;
        } else {
            n.dropped.fetch_add(1, Ordering::Relaxed);
            break;
        }
    }
    if kept == 0 {
        return Ok(None);
    }
    n.kept.fetch_add(kept, Ordering::Relaxed);
    n.before.fetch_add(before, Ordering::Relaxed);
    n.after.fetch_add(cur.ands.len() as u64, Ordering::Relaxed);
    Ok(Some(cur))
}

/// The command on the session `s`, per unit. See the module doc.
///
/// # Errors
/// The error of the job (cancelled, over budget), or the unit that could not be run.
pub fn par_area_extract_in<S: Storage + Sync>(
    s: &mut S,
    params: AreaExtractParams,
    job: &Job,
) -> Result<AreaExtractStats, Dc2Error> {
    par_area_extract_with(s, params, job, CHUNK_COST, PART_NODES)
}

/// [`par_area_extract_in`] with the cost of a chunk of units and the nodes of a part of the
/// extraction given: a test sets them small. Not knobs.
///
/// # Errors
/// As [`par_area_extract_in`].
pub fn par_area_extract_with<S: Storage + Sync>(
    s: &mut S,
    params: AreaExtractParams,
    job: &Job,
    chunk_cost: u64,
    part_nodes: usize,
) -> Result<AreaExtractStats, Dc2Error> {
    let faults = s.aux().faults;
    let n = Counters::default();
    let run = |aig: &Aig, k: u32| run_job(aig, params, k, faults, part_nodes, job, &n);
    let unit = UnitRun {
        untagged_only: !faults.fx_in_regions,
        run: &run,
    };
    let units = par_units_with(s, &unit, job, chunk_cost)?;
    let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
    Ok(AreaExtractStats {
        units,
        rounds_kept: get(&n.kept),
        rounds_dropped: get(&n.dropped),
        cover_nodes: get(&n.cover_nodes),
        divisors: get(&n.divisors),
        ands_before: get(&n.before),
        ands_after: get(&n.after),
        dc: n.dc.lock().map(|d| *d).unwrap_or_default(),
    })
}

/// One round on a model, with no unit and no session: the reference of the tests.
///
/// # Errors
/// The text of the step that failed.
#[cfg(feature = "testing")]
pub fn round_on(
    aig: &Aig,
    dc: Option<&DcParams>,
    faults: Faults,
    part_nodes: usize,
) -> Result<Aig, String> {
    let cur = abc_read_order(aig).map_err(|e| e.0)?;
    round(&cur, dc, faults, part_nodes, &Job::default())
        .map(|r| r.answer)
        .map_err(|e| match e {
            RoundError::Job(d) => d.message,
            RoundError::Step(m) => m,
        })
}
