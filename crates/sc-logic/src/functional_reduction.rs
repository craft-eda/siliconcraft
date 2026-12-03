//! Functional reduction: the port of mockturtle `functional_reduction`.
//!
//! Source: `lsils/mockturtle` at `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`,
//! `include/mockturtle/algorithms/functional_reduction.hpp` (`functional_reduction_impl::run`,
//! `substitute_constants`, `substitute_equivalent_nodes`, `try_node`, `found_cex`,
//! `reseed_patterns`; the defaults of `functional_reduction_params`) and
//! `algorithms/circuit_validator.hpp` (the SAT validation with a conflict limit and the restart
//! of the solver when it holds too many clauses).
//!
//! The flow: the constants first (a node whose values are all 0 or all 1 on the patterns, proved by
//! SAT); then every gate in order is compared with the nodes of its transitive fanin in depth-first
//! order, and then with the fanouts of those nodes whose fanins are all in the set; the first node
//! with equal or opposite values is proved by SAT and replaces the gate. A counter-example is a new
//! pattern; more than `max_patterns` patterns start again from random ones. The pass repeats
//! until the size no longer shrinks (at most `max_iterations` more times).
//!
//! The network is any [`Storage`] ([`functional_reduction_in`]): an [`crate::inc::IncAig`], or the session of
//! a Bit IR module ([`crate::BitNet`]). `substitute_node` is [`Edit::replace`] (the fanouts move
//! to the replacement, nodes that become equal to a node that exists are merged in turn, the
//! nodes only the replaced one used are deleted), and the fanout lists and counts are those of
//! the storage. The reads are the AND view: an XOR row of a session is a free input of the
//! simulation, of the SAT queries and of the walks (a proof over free XOR rows holds for the
//! rows' values too), and a node is replaced only by a node of its own region tag. The [`Xag`]
//! entry point ([`functional_reduction`]) is an AIG: a network with an XOR gate or a tag is
//! refused ([`SweepError::Unsupported`]).
//!
//! Restructured against the source:
//! - the simulation is `sc-sim` over the network as it was read: every substitution keeps the
//!   function of every live node, so its rows stay valid; rows are computed for all the nodes when
//!   a row is needed after new patterns (mockturtle simulates the node);
//! - the validation is two solver calls per pair with the conflict limit each (mockturtle: one
//!   call on the miter); a call over the limit is a timeout and the pair is not merged;
//! - the constant of `IncAig` is 0 (the literal `LocalLit::FALSE`), the constant of the solver's
//!   network too, so literals pass to the solver as they are.

use sc_kernel::Job;
use sc_sat::{Lit as SatLit, Model, SatResult};

use crate::algo::{AigOps, Edit};
use crate::net::{Kind, Xag};
use crate::network::{LocalLit, Reader};
use crate::rwr::{from_inc, to_inc};
use crate::storage::{Obj, Storage};
use crate::sweep::{Cnf, Rng, Sim, Sweep, SweepError};

/// The parameters (`functional_reduction_params`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrParams {
    /// The passes after the first, at most; the passes stop when the size does not shrink
    /// (`max_iterations`).
    pub max_iterations: u32,
    /// The patterns at the start and after a reseed (`num_patterns`).
    pub num_patterns: usize,
    /// The patterns above which they are made again (`max_patterns`).
    pub max_patterns: usize,
    /// The nodes of the transitive fanin compared with one gate (`max_TFI_nodes`).
    pub max_tfi: usize,
    /// A node with more fanouts than this does not give its fanouts as candidates
    /// (`skip_fanout_limit`).
    pub skip_fanout: usize,
    /// The conflict limit of a SAT call (`conflict_limit`); `None`: only the job limits it.
    pub conflicts: Option<u64>,
    /// The clauses above which the solver is dropped after a validation (`max_clauses`).
    pub max_clauses: usize,
    /// The seed of the patterns.
    pub seed: u64,
}

impl Default for FrParams {
    fn default() -> Self {
        FrParams {
            max_iterations: 10,
            num_patterns: 256,
            max_patterns: 1024,
            max_tfi: 1000,
            skip_fanout: 100,
            conflicts: Some(100),
            max_clauses: 1000,
            seed: 1,
        }
    }
}

/// What a functional reduction did (`functional_reduction_stats`). A pair over the conflict
/// limit is a timeout and is not merged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrStats {
    /// Nodes replaced by a constant.
    pub const_accepts: u32,
    /// Nodes replaced by an equal or opposite node.
    pub equ_accepts: u32,
    /// Pairs that were told apart (a counter-example each).
    pub cex: u32,
    /// Proofs (UNSAT): `const_accepts + equ_accepts`.
    pub reductions: u32,
    /// Pairs over the conflict limit.
    pub timeouts: u32,
}

enum Check {
    Equal,
    Different,
    Timeout,
}

struct Fr<'a, S: Storage> {
    a: &'a mut S,
    /// The ids that are inputs of the AND view when the pass starts: the inputs and the XOR rows
    /// (they are the free variables of the simulation).
    leaves: Vec<u32>,
    /// The ids below it have a row of the simulation; a row that an edit makes later has none.
    limit: u32,
    p: FrParams,
    stamp: Vec<u32>,
    trav: u32,
    sim: Sim,
    rng: Rng,
    nbits: usize,
    dirty: bool,
    cnf: Cnf,
    stats: FrStats,
    job: &'a Job,
}

impl<S: Storage> Fr<'_, S> {
    fn mask(&self, w: usize) -> u64 {
        let full = self.nbits / 64;
        if w < full {
            u64::MAX
        } else if w == full && !self.nbits.is_multiple_of(64) {
            (1u64 << (self.nbits % 64)) - 1
        } else {
            0
        }
    }

    fn fresh(&mut self) {
        if self.dirty {
            self.sim.eval();
            self.dirty = false;
        }
    }

    /// 0: different; 1: equal; 2: opposite, on the patterns so far.
    fn relation(&self, a: u32, b: u32) -> u8 {
        let (ra, rb) = (self.sim.row(a), self.sim.row(b));
        let (mut eq, mut ne) = (true, true);
        for w in 0..self.sim.words() {
            let m = self.mask(w);
            eq &= (ra[w] ^ rb[w]) & m == 0;
            ne &= (ra[w] ^ !rb[w]) & m == 0;
        }
        // Row 0 is zeros, the constant 0 of `IncAig`.
        if eq {
            1
        } else if ne {
            2
        } else {
            0
        }
    }

    fn random_patterns(&mut self) {
        for k in 0..self.leaves.len() {
            let node = self.leaves[k];
            for w in 0..self.sim.words() {
                let v = self.rng.word();
                self.sim.row_mut(node)[w] = v;
            }
        }
        self.nbits = self.p.num_patterns;
        self.sim.eval();
        self.dirty = false;
    }

    /// Validates `x == y` (two literals of the network).
    fn validate(&mut self, x: LocalLit, y: LocalLit) -> Result<Check, SweepError> {
        let a = &self.a;
        let gate = |n: u32| a.and_fanins(n).map(|f| (Kind::And, f));
        let vx = self.cnf.var_of(x.node(), &gate);
        let vy = self.cnf.var_of(y.node(), &gate);
        let lx = SatLit::new(vx, !x.is_compl());
        let ly = SatLit::new(vy, !y.is_compl());
        let mut result = Check::Equal;
        for q in [[lx, !ly], [!lx, ly]] {
            match self.cnf.solve(&q, self.p.conflicts, self.job)? {
                SatResult::Sat(model) => {
                    self.found_cex(&model);
                    result = Check::Different;
                    break;
                }
                SatResult::Exhausted => {
                    result = Check::Timeout;
                    break;
                }
                SatResult::Unsat(_) => {}
            }
        }
        if self.cnf.num_clauses() > self.p.max_clauses {
            self.cnf.reset();
        }
        Ok(result)
    }

    fn found_cex(&mut self, model: &Model) {
        self.stats.cex += 1;
        let bit = self.nbits;
        for k in 0..self.leaves.len() {
            let node = self.leaves[k];
            let v = self.cnf.known(node).is_some_and(|v| model.value(v));
            let row = self.sim.row_mut(node);
            if (row[bit / 64] >> (bit % 64) & 1 == 1) != v {
                row[bit / 64] ^= 1u64 << (bit % 64);
            }
        }
        self.nbits += 1;
        if self.nbits > self.p.max_patterns {
            self.random_patterns();
        } else {
            self.dirty = true;
        }
    }

    fn substitute_constants(&mut self) -> Result<(), SweepError> {
        for n in 0..self.limit {
            if !self.a.is_and(n) {
                continue;
            }
            self.fresh();
            let target = match self.relation(n, 0) {
                1 => LocalLit::FALSE,
                2 => LocalLit::TRUE,
                _ => continue,
            };
            match self.validate(LocalLit::new(n, false), target)? {
                Check::Equal => {
                    self.stats.reductions += 1;
                    self.stats.const_accepts += 1;
                    if self.a.num_fanouts(n) > 0 {
                        self.a.replace(n, target, false);
                    }
                }
                Check::Different => {}
                Check::Timeout => self.stats.timeouts += 1,
            }
        }
        Ok(())
    }

    /// `try_node`: `false` when `root` was replaced (stop looking).
    fn try_node(&mut self, root: u32, n: u32) -> Result<bool, SweepError> {
        // a node of another region is not a replacement, and a row made by an edit has no values
        if n >= self.limit || (n != 0 && self.a.tag(n) != self.a.tag(root)) {
            return Ok(true);
        }
        self.fresh();
        let g = match self.relation(root, n) {
            1 => LocalLit::new(n, false),
            2 => LocalLit::new(n, true),
            _ => return Ok(true),
        };
        match self.validate(LocalLit::new(root, false), g)? {
            Check::Equal => {
                self.stats.reductions += 1;
                self.stats.equ_accepts += 1;
                if self.a.num_fanouts(root) > 0 {
                    self.a.replace(root, g, false);
                }
                Ok(false)
            }
            Check::Different => Ok(true),
            Check::Timeout => {
                self.stats.timeouts += 1;
                Ok(true)
            }
        }
    }

    /// The depth-first walk of the transitive fanin of the root (`foreach_transitive_fanin_rec`)
    /// on an explicit stack: `false` when the walk must stop.
    fn walk(
        &mut self,
        start: u32,
        root: u32,
        tfi: &mut Vec<u32>,
        keep: &mut bool,
    ) -> Result<bool, SweepError> {
        // A frame is a node and the next fanin to look at.
        let mut stack: Vec<(u32, usize)> = Vec::new();
        self.stamp[start as usize] = self.trav;
        tfi.push(start);
        if tfi.len() > self.p.max_tfi {
            return Ok(false);
        }
        *keep = self.try_node(root, start)?;
        if !*keep {
            return Ok(false);
        }
        stack.push((start, 0));
        while let Some(&(n, k)) = stack.last() {
            let next = self.a.and_fanins(n).and_then(|f| f.get(k).copied());
            let Some(l) = next else {
                stack.pop();
                continue;
            };
            if let Some(top) = stack.last_mut() {
                top.1 += 1;
            }
            let m = l.node();
            if m >= self.limit || self.stamp[m as usize] == self.trav {
                continue;
            }
            self.stamp[m as usize] = self.trav;
            tfi.push(m);
            if tfi.len() > self.p.max_tfi {
                return Ok(false);
            }
            *keep = self.try_node(root, m)?;
            if !*keep {
                return Ok(false);
            }
            stack.push((m, 0));
        }
        Ok(true)
    }

    fn substitute_equivalent_nodes(&mut self) -> Result<(), SweepError> {
        for root in 0..self.limit {
            let Some(fan) = self.a.and_fanins(root) else {
                continue;
            };
            self.trav += 1;
            self.stamp[root as usize] = self.trav;
            let mut tfi = Vec::new();
            let mut keep = true;
            for l in fan {
                if !self.walk(l.node(), root, &mut tfi, &mut keep)? {
                    break;
                }
            }
            if !keep {
                continue;
            }
            let mut j = 0;
            while j < tfi.len() && tfi.len() <= self.p.max_tfi && keep {
                let n = tfi[j];
                j += 1;
                if self.a.num_fanouts(n) > self.p.skip_fanout {
                    continue;
                }
                for r in self.a.fanouts(n).to_vec() {
                    let Reader::Gate(p) = r else { continue };
                    if p >= self.limit || self.stamp[p as usize] == self.trav {
                        continue;
                    }
                    let Some(pf) = self.a.and_fanins(p) else {
                        continue;
                    };
                    if pf
                        .iter()
                        .any(|l| self.stamp[l.node() as usize] != self.trav)
                        || pf.iter().any(|l| l.node() == root)
                    {
                        continue;
                    }
                    tfi.push(p);
                    self.stamp[p as usize] = self.trav;
                    keep = self.try_node(root, p)?;
                    if !keep {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Functional reduction of `x` (mockturtle `functional_reduction`): constant nodes and nodes
/// equal to one of their neighbours are replaced; the result is hashed.
///
/// A pair over the conflict limit is counted in `timeouts` and kept. The result computes the same
/// function at every output as `x`.
///
/// # Errors
/// `KRN0002` or `KRN0003` of the job, a network the simulation cannot hold, or a network with
/// an XOR gate or a tag.
pub fn functional_reduction(
    x: &Xag,
    p: &FrParams,
    job: &Job,
) -> Result<Sweep<FrStats>, SweepError> {
    if x.gates().any(|(_, g)| g.tag != 0) {
        return Err(SweepError::Unsupported(
            "functional reduction takes an untagged network".to_owned(),
        ));
    }
    let mut a = to_inc(x).map_err(|e| SweepError::Unsupported(e.to_string()))?;
    let stats = run(&mut a, p, job)?;
    Ok(Sweep {
        xag: from_inc(&a),
        stats,
    })
}

/// [`functional_reduction`] on any [`Storage`], in place: the one copy of the pass, run on an
/// `IncAig` or on the session of a Bit IR module ([`crate::BitNet`]). The first step is
/// `Abc_AigCleanup`, as in the other node ports; at the end the ids are those of a walk from the
/// outputs ([`AigOps::renumber`]), which drops what the replacements left unread. A role moves
/// with the node it follows (`replace`), a replacement is a node of the same region tag, and an
/// XOR row is a free input of the proofs. Serial: one solver and one simulation, as in the
/// source.
///
/// # Errors
/// As [`functional_reduction`], but for the network kinds, which the storage takes.
pub fn functional_reduction_in<S: Storage>(
    s: &mut S,
    p: &FrParams,
    job: &Job,
) -> Result<FrStats, SweepError> {
    s.cleanup();
    let stats = run(s, p, job)?;
    s.renumber();
    Ok(stats)
}

fn run<S: Storage>(a: &mut S, p: &FrParams, job: &Job) -> Result<FrStats, SweepError> {
    let words = p.max_patterns.max(p.num_patterns).div_ceil(64).max(1);
    let p = FrParams {
        max_patterns: words * 64,
        num_patterns: p.num_patterns.min(words * 64),
        ..*p
    };
    let a_faults = a.aux().faults;
    let limit = a.num_ids();
    let leaves: Vec<u32> = (0..limit).filter(|&n| a.obj(n) == Obj::Input).collect();
    let mut fr = Fr {
        stamp: vec![0; limit as usize],
        sim: Sim::from_storage(a, words)?,
        a,
        leaves,
        limit,
        p,
        trav: 0,
        rng: Rng::new(p.seed),
        nbits: 0,
        dirty: false,
        cnf: Cnf::with_fault(a_faults.sweep_encoder_shortens_clause),
        stats: FrStats::default(),
        job,
    };
    fr.random_patterns();
    fr.substitute_constants()?;
    let mut size = fr.a.num_ands();
    fr.substitute_equivalent_nodes()?;
    let mut iterations = 0;
    while p.max_iterations > 0 && iterations <= p.max_iterations && fr.a.num_ands() != size {
        iterations += 1;
        size = fr.a.num_ands();
        fr.substitute_equivalent_nodes()?;
    }
    Ok(fr.stats)
}
