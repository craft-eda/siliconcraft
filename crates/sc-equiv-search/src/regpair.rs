//! Candidate pairs between gold register bits and netlist flops, by name.
//!
//! The name of a netlist flop is its instance path when the instance has the form
//! `<register>_reg[<bit>]`, else the declared name of the net bit that its output drives (the
//! model reads both from the netlist, see `flop_net_names` in `sc-equiv-model`), such as
//! `u0.q[3]`; synthesis names the flop itself `<register>_reg[<bit>]` (a
//! scalar `<register>_reg`, an array element `m_reg[e][i]`), the rule of `sc_core::reg_name`
//! that synthesis, the netlist reader and `bench sec` share (the name is only a hint here, see
//! below). Both are read: the name as it
//! stands is tried first, then without `_reg`, then, for the clash name `foo__reg` of a
//! register `foo_`, without the `_` too. A scalar flop name that matches no gold bit pairs with
//! `<name>[0]` when that is the only gold bit of `<name>` (a register one bit wide, declared as
//! a vector, which synthesis names as a scalar). Gold names are the declared bit names of the mapping
//! (`u0.q[3]`, `rf[5][7]`, `st.f[2]`); a struct field is a dotted piece like an instance, so
//! both sides compare the whole dotted path with the indices after it. A gold bit of a register
//! of a packed struct type also pairs by the name of its bit in the packed vector
//! (`NameTable::flat`: `s_q[6]` for `s_q[31:0].cause[6]`), which is how synthesis names its
//! flops (`s_q_reg[6]`). Backslash quotes are removed on both sides, so `a\.b` and `a.b` read
//! the same.
//!
//! The name is a hint and the pair a candidate lemma: a wrong pair is dropped by simulation or
//! by induction, a missing pair costs a lemma, and neither changes a verdict. A name that more
//! than one bit claims on either side gives no pair, never a guess. One hash lookup per entry:
//! `O(bits)` expected, no pass over pairs of names.

use std::collections::HashMap;

use sc_core::reg_name::{Key, key_name, keys as flop_keys, split, unescape};
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, LatchId, Lit, NameTable, RailMap, Side};

use crate::candidate::Candidate;
use crate::regreport::Unmatched;
use crate::signature::{SimScope, candidates_on};

/// How many names each rule used or refused.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct RegPairStats {
    /// Gold entries of the table.
    pub gold_bits: usize,
    /// Gold entries that are not a bit name (a range selector, no identifier).
    pub gold_unreadable: usize,
    /// Impl entries of the table.
    pub impl_bits: usize,
    /// Impl entries that are not a name with integer bit indices.
    pub impl_unreadable: usize,
    /// Bit pairs produced (one per name; with unknown polarity two candidates each).
    pub paired: usize,
    /// Readable gold bits that no readable flop name matches.
    pub unmatched_gold: usize,
    /// Readable flops that no gold bit matches.
    pub unmatched_impl: usize,
    /// Names that match on both sides but more than one bit claims on a side.
    pub ambiguous_names: usize,
    /// Gold bits that sit under an ambiguous name.
    pub ambiguous_gold: usize,
    /// Flops that sit under an ambiguous name.
    pub ambiguous_impl: usize,
}

/// The candidates of the rule and their counts.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct RegPairs {
    /// `Equal` or `Inverse` of (gold latch, impl latch), in the order of the gold latches.
    pub candidates: Vec<Candidate>,
    /// The counts.
    pub stats: RegPairStats,
    /// The names of the unmatched bits, by stem.
    pub unmatched: Unmatched,
}

/// The keys of a gold bit: its declared name, then the name of the bit in the packed vector
/// of its register when it has one (`NameTable::flat`, a register of a packed struct type or of two
/// or more packed ranges (`mem_q[1][381]` is `mem_q[822]`),
/// whose flops synthesis names by vector bit: `s_q_reg[6]` for `s_q[31:0].cause[6]`).
pub(crate) fn gold_keys(names: &NameTable, id: LatchId, name: &str) -> Vec<Key> {
    let mut keys: Vec<Key> = split(name).into_iter().collect();
    if let Some(k) = names.flat(id).and_then(split)
        && !keys.contains(&k)
    {
        keys.push(k);
    }
    keys
}

/// The pairs of gold register bits and netlist flops by name.
///
/// `inverted` says, for an impl latch, whether it stores the complement of the register bit
/// (`Some(true)`: a flop that holds the inverted value), the plain value (`Some(false)`), or
/// is not known (`None`: both `Equal` and `Inverse` are proposed and simulation keeps the
/// true one). The order is the creation order of the gold latches, `Equal` before `Inverse`.
#[must_use]
pub fn register_pairs(
    aig: &Aig,
    names: &NameTable,
    inverted: &dyn Fn(LatchId) -> Option<bool>,
) -> RegPairs {
    let mut stats = RegPairStats::default();
    let mut unmatched = Unmatched::default();
    // key -> (count, first gold latch)
    let mut gold: HashMap<Key, (u32, LatchId)> = HashMap::new();
    for (id, side, name) in names.iter() {
        if side != Side::Gold {
            continue;
        }
        stats.gold_bits += 1;
        let keys = gold_keys(names, id, name);
        if keys.is_empty() {
            stats.gold_unreadable += 1;
        }
        for k in keys {
            gold.entry(k).or_insert((0, id)).0 += 1;
        }
    }
    // stem -> the number of gold bit keys under it.
    let mut stem_bits: HashMap<&str, usize> = HashMap::new();
    for (stem, _) in gold.keys() {
        *stem_bits.entry(stem.as_str()).or_default() += 1;
    }
    // gold key -> (count, first impl latch); each flop resolves to one gold key or none.
    let mut flops: HashMap<Key, (u32, LatchId)> = HashMap::new();
    for (id, side, name) in names.iter() {
        if side != Side::Impl {
            continue;
        }
        stats.impl_bits += 1;
        let Some(split_name) = split(name) else {
            stats.impl_unreadable += 1;
            continue;
        };
        let found = flop_keys(&split_name)
            .find(|k| gold.contains_key(k))
            .or_else(|| {
                // A scalar flop of a register that is one bit wide: the gold name is `name[0]`.
                flop_keys(&split_name)
                    .filter(|(_, idx)| idx.is_empty())
                    .map(|(stem, _)| (stem, vec![0]))
                    .find(|k| gold.contains_key(k) && stem_bits.get(k.0.as_str()) == Some(&1))
            });
        let Some(key) = found else {
            stats.unmatched_impl += 1;
            unmatched.add_impl(&split_name.0, key_name(&split_name));
            continue;
        };
        flops.entry(key).or_insert((0, id)).0 += 1;
    }
    let mut out = Vec::new();
    let lit = |id: LatchId| aig.latch_lit(id);
    for (id, side, name) in names.iter() {
        if side != Side::Gold {
            continue;
        }
        let keys = gold_keys(names, id, name);
        if keys.is_empty() {
            continue;
        }
        let Some((key, &(inn, impl_id))) = keys.iter().find_map(|k| flops.get(k).map(|f| (k, f)))
        else {
            stats.unmatched_gold += 1;
            unmatched.add_gold(&keys[0].0, unescape(name));
            continue;
        };
        let (gn, first) = gold[key];
        if gn != 1 || inn != 1 {
            stats.ambiguous_gold += 1;
            if first == id {
                stats.ambiguous_names += 1;
                stats.ambiguous_impl += inn as usize;
            }
            continue;
        }
        let (Some(g), Some(i)) = (lit(id), lit(impl_id)) else {
            continue;
        };
        stats.paired += 1;
        match inverted(impl_id) {
            Some(false) => out.push(Candidate::Equal(g, i)),
            Some(true) => out.push(Candidate::Inverse(g, i)),
            None => {
                out.push(Candidate::Equal(g, i));
                out.push(Candidate::Inverse(g, i));
            }
        }
    }
    RegPairs {
        candidates: out,
        stats,
        unmatched,
    }
}

/// The candidate lemma set of [`seed_candidates`] and where it came from.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Seeds {
    /// The candidates, without repeats, in the order of [`seed_candidates`].
    pub candidates: Vec<Candidate>,
    /// The exact name pairs, before repeats are dropped.
    pub names: usize,
    /// The register pairs by name, before repeats are dropped.
    pub registers: usize,
    /// The simulation candidates, before repeats are dropped.
    pub sim: usize,
    /// The candidates `gx == 0` for the x latch `gx` of each paired gold bit.
    pub x_zeros: usize,
    /// The simulation candidates that relate two register bits.
    pub reg_classes: usize,
    /// The equalities of two free-start register bits excused by a register literal
    /// ([`crate::excused`]).
    pub excused: usize,
    /// The free-start bits beyond `MAX_FREE_BITS` that the excused search cut.
    pub excused_bits_cut: usize,
    /// The simulation constants that guard the x sources ([`x_guards`]).
    pub x_guards: usize,
    /// The simulation constants of the value latches that the x guards read
    /// ([`guard_latches`]).
    pub x_guard_latches: usize,
    /// The candidates from the RTL in the paired loop, after repeats are dropped and the cap.
    pub rtl: usize,
    /// The simulation constants of the gold register bits that no name or register pair covers
    /// (the target: a register that only holds its reset value, its flop removed), and of their
    /// x latches, in the paired loop.
    pub holds: usize,
    /// The constants from the record (`equiv-record`), after pairing, before repeats are
    /// dropped.
    pub record_const: usize,
    /// The equalities and complements from the record, after pairing, before repeats are
    /// dropped.
    pub record_merge: usize,
    /// The entries of the record that no single gold register bit claims.
    pub record_unpaired: usize,
    /// How many of `holds` the record also proposes.
    pub record_holds: usize,
    /// The counts of the register pairing.
    pub reg_stats: RegPairStats,
    /// The names of the registers it left unmatched.
    pub unmatched: Unmatched,
    /// How many of `candidates` come first: the name and register pairs, the x latches of the
    /// paired gold bits at 0, the simulation classes of two register bits, the excused
    /// equalities, the x guards, the holds and the candidates from the RTL. The other simulation
    /// candidates follow.
    pub paired: usize,
    /// The simulation candidates without repeats among themselves (a repeat of a pair stays).
    pub simulated: Vec<Candidate>,
}

/// The candidate lemma set that `induct` starts from: the exact name pairs, the register
/// pairs by name (the polarity from the name table), the x latch of each paired gold bit at 0,
/// the simulation classes of two register bits, the excused equalities of two free-start
/// register bits ([`crate::excused`]), the x guards, the simulation constants of the gold bits
/// that no pair covers, then the other simulation candidates.
/// Duplicates are dropped
/// (the first occurrence stays), so the order is deterministic. `sim` is the rounds, steps and
/// seed of the simulation candidates.
#[must_use]
pub fn seed_candidates(
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    sim: (u32, u32, u64),
) -> Vec<Candidate> {
    seeds(aig, names, rails, sim, SimScope::Nodes).candidates
}

/// [`seed_candidates`] with the size of each source, the simulation candidates for the nodes of
/// `scope`.
#[must_use]
pub fn seeds(
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    sim: (u32, u32, u64),
    scope: SimScope,
) -> Seeds {
    seeds_with(aig, names, rails, sim, scope, &[])
}

/// The simulation constants of the gold register bits that no name or register pair covers,
/// and of their x latches (see [`Seeds::holds`]). `O(names + simulated)`.
fn holds_of(
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    by_name: &[Candidate],
    regs: &RegPairs,
    simulated: &[Candidate],
) -> Vec<Candidate> {
    // A gold register bit that no name or register pair covers is, in the case this targets, a
    // register whose flop synthesis replaced by the constant it holds (an ambiguous or
    // unreadable name gives the same). The pairs that read it are inductive only together with that constant,
    // so it joins the paired loop: left to the second loop, the pairs fail first and the loop
    // that runs on every simulation candidate has to do the whole proof. Its x latch joins too.
    let paired_gold: std::collections::HashSet<u32> = regs
        .candidates
        .iter()
        .filter_map(|c| match *c {
            Candidate::Equal(g, _) | Candidate::Inverse(g, _) => Some(g.var()),
            Candidate::Const(..)
            | Candidate::EqualWhen(..)
            | Candidate::Or2(..)
            | Candidate::Or3(..) => None,
        })
        .chain(by_name.iter().filter_map(|c| match *c {
            Candidate::Equal(g, _) => Some(g.var()),
            _ => None,
        }))
        .collect();
    let mut alone: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for (id, side, _) in names.iter() {
        if side != Side::Gold {
            continue;
        }
        let Some(lit) = aig.latch_lit(id) else {
            continue;
        };
        if paired_gold.contains(&lit.var()) {
            continue;
        }
        alone.insert(lit.var());
        if let Some(x) = rails.get(lit)
            && matches!(aig.node(x.var()), Some(Node::Latch(_)))
        {
            alone.insert(x.var());
        }
    }
    let holds: Vec<Candidate> = simulated
        .iter()
        .copied()
        .filter(|c| matches!(*c, Candidate::Const(l, _) if alone.contains(&l.var())))
        .collect();
    holds
}

/// The most candidates from the RTL ([`crate::rtl`]) the paired loop takes, in their order.
pub const MAX_RTL_CANDIDATES: usize = 4096;

/// [`seeds`] with the candidates read off the RTL (`rtl`, [`crate::rtl`]) in the paired loop
/// after the holds: those not already there, at most [`MAX_RTL_CANDIDATES`]. The
/// simulation candidates are as in [`seeds`].
#[must_use]
pub fn seeds_with(
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    sim: (u32, u32, u64),
    scope: SimScope,
    rtl: &[Candidate],
) -> Seeds {
    seeds_with_record(aig, names, rails, sim, scope, rtl, None)
}

/// [`seeds_with`] with the facts of a record file (`record`, [`crate::record`]): its
/// candidates come first among the simulation candidates (after the register pairs and the x
/// latches), without repeats; the simulation candidates stay, so an entry that is stale costs
/// nothing.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one list of candidate sources in their order, each commented"
)]
pub fn seeds_with_record(
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    sim: (u32, u32, u64),
    scope: SimScope,
    rtl: &[Candidate],
    record: Option<&crate::record::Record>,
) -> Seeds {
    seeds_with_record_on(
        &crate::simulate::SimCache::new(),
        aig,
        names,
        rails,
        sim,
        scope,
        rtl,
        record,
    )
}

/// [`seeds_with_record`] with the simulation model of `aig` in `cache`, which the caller shares
/// with the induction of the same AIG.
#[must_use]
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "one list of candidate sources in their order, each commented, and the shared model"
)]
pub fn seeds_with_record_on(
    cache: &crate::simulate::SimCache,
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    sim: (u32, u32, u64),
    scope: SimScope,
    rtl: &[Candidate],
    record: Option<&crate::record::Record>,
) -> Seeds {
    let rec = record.map(|r| crate::record::seeds_of(r, aig, names));
    let by_name = crate::names::name_pairs(aig, names);
    let regs = register_pairs(aig, names, &|id| Some(names.is_inverted(id)));
    let model = cache.get(aig);
    let simulated = candidates_on(model, aig, rails, sim.0, sim.1, sim.2, scope);
    let (n_names, n_regs, n_sim) = (by_name.len(), regs.candidates.len(), simulated.len());
    // A pair `gx | g == i` says nothing where the x latch `gx` of its gold bit is 1, so each
    // paired gold bit with an x latch also gets `gx == 0`; with both, the pair holds as
    // `g == i`.
    let x_zeros: Vec<Candidate> = regs
        .candidates
        .iter()
        .filter_map(|c| match *c {
            Candidate::Equal(g, _) | Candidate::Inverse(g, _) => {
                rails.get(Lit::new(g.var(), false))
            }
            Candidate::Const(..)
            | Candidate::EqualWhen(..)
            | Candidate::Or2(..)
            | Candidate::Or3(..) => None,
        })
        .filter(|x| !x.is_negated() && matches!(aig.node(x.var()), Some(Node::Latch(_))))
        .map(|x| Candidate::Const(x, false))
        .collect();
    // The simulation classes of two register bits (gold with gold, such as the replicated
    // `instr_rdata_id_o` and `instr_rdata_alu_id_o` of ibex, impl with impl, or across):
    // a pair may be inductive only together with them.
    let regs_of: std::collections::HashSet<u32> = names
        .iter()
        .filter_map(|(id, _, _)| aig.latch(id).map(|l| l.var))
        .collect();
    let reg_classes: Vec<Candidate> = simulated
        .iter()
        .copied()
        .filter(|c| match *c {
            Candidate::Equal(a, b) | Candidate::Inverse(a, b) => {
                regs_of.contains(&a.var()) && regs_of.contains(&b.var())
            }
            Candidate::Const(..)
            | Candidate::EqualWhen(..)
            | Candidate::Or2(..)
            | Candidate::Or3(..) => false,
        })
        .collect();
    // The simulation constants of the gates that make x where no x latch is 1 (an index read
    // out of its range, an x constant chosen by a select): `gx == 0` is inductive only
    // together with them.
    // More guards than `gx == 0` lemmas means the walk crossed value cones, which the paired
    // loop may not finish within its budget; then the paired loop goes without them.
    let mut x_guards = x_guards(aig, rails, &simulated);
    if x_guards.len() > x_zeros.len() {
        x_guards.clear();
    }
    let guard_latches = guard_latches(aig, rails, &simulated, &x_guards);
    // Two free-start register bits loaded together under a valid bit are equal only where it
    // is 1, and a pair may be inductive only together with that.
    let found = crate::excused::excused_on(model, aig, names, rails, sim.0, sim.1, sim.2);
    let (excused, excused_bits_cut) = (found.candidates, found.bits_cut);
    let holds = holds_of(aig, names, rails, &by_name, &regs, &simulated);
    let n_holds = holds.len();
    let record_holds = rec.as_ref().map_or(0, |r| {
        let have: std::collections::HashSet<Candidate> = r.consts.iter().copied().collect();
        holds.iter().filter(|h| have.contains(h)).count()
    });
    let (record_const, record_merge, record_unpaired) = rec
        .as_ref()
        .map_or((0, 0, 0), |r| (r.consts.len(), r.merges.len(), r.unpaired));
    let from_record: Vec<Candidate> = rec
        .map(|r| r.consts.into_iter().chain(r.merges).collect())
        .unwrap_or_default();
    let (n_x_zeros, n_reg_classes) = (x_zeros.len(), reg_classes.len());
    let mut seen = std::collections::HashSet::new();
    let mut candidates: Vec<Candidate> = by_name
        .into_iter()
        .chain(regs.candidates)
        .chain(x_zeros)
        .chain(from_record)
        .chain(reg_classes)
        .chain(excused.iter().copied())
        .chain(x_guards.iter().copied())
        .chain(guard_latches.iter().copied())
        .chain(holds)
        .filter(|c| seen.insert(*c))
        .collect();
    let before = candidates.len();
    candidates.extend(
        rtl.iter()
            .copied()
            .filter(|c| seen.insert(*c))
            .take(MAX_RTL_CANDIDATES),
    );
    let n_rtl = candidates.len() - before;
    let paired = candidates.len();
    let mut own = std::collections::HashSet::new();
    let simulated: Vec<Candidate> = simulated.into_iter().filter(|c| own.insert(*c)).collect();
    candidates.extend(simulated.iter().copied().filter(|c| seen.insert(*c)));
    Seeds {
        candidates,
        names: n_names,
        registers: n_regs,
        sim: n_sim,
        x_zeros: n_x_zeros,
        reg_classes: n_reg_classes,
        excused: excused.len(),
        excused_bits_cut,
        x_guards: x_guards.len(),
        x_guard_latches: guard_latches.len(),
        rtl: n_rtl,
        holds: n_holds,
        record_const,
        record_merge,
        record_unpaired,
        record_holds,
        reg_stats: regs.stats,
        unmatched: regs.unmatched,
        paired,
        simulated,
    }
}

/// The simulation constants of the value latches that the x guards read.
///
/// A guard `gate == 0` or `latch == 0` is inductive only with what it reads: the walk of
/// [`x_guards`] follows one input that explains each constant and stops at a latch, so the
/// latches that the rest of the gate or the next state of a guard latch reads (the low bits of
/// an aligned index that a select needs to stay in range) are not among the guards. Here each
/// guard gate is expanded through all its inputs down to the latches, and each guard latch,
/// however it is reached, through its next state down to the latches; a latch that
/// `simulated` holds as a constant, that is no x latch and no guard, is a candidate. A latch
/// that is no guard is a leaf and is not expanded. Untrusted like every candidate.
///
/// Cost: one pass over `simulated` and the rails for the two lookup tables, and each gate and
/// latch of the cones once (a hash set of the cone, not an array of the design):
/// `O(simulated + rails + cones of the guards)`. The cones are the combinational fan-in of the
/// guards and of the next states of the guard latches; there is no other bound, and a guard
/// list that [`seeds`] cleared gives nothing.
#[must_use]
pub fn guard_latches(
    aig: &Aig,
    rails: &RailMap,
    simulated: &[Candidate],
    guards: &[Candidate],
) -> Vec<Candidate> {
    if guards.is_empty() {
        return Vec::new();
    }
    let consts: HashMap<u32, bool> = simulated
        .iter()
        .filter_map(|c| match *c {
            Candidate::Const(l, v) => Some((l.var(), v ^ l.is_negated())),
            _ => None,
        })
        .collect();
    let x_latch: std::collections::HashSet<u32> = rails
        .iter()
        .filter(|(_, x)| !x.is_negated())
        .map(|(_, x)| x.var())
        .collect();
    let guard_vars: std::collections::HashSet<u32> = guards
        .iter()
        .filter_map(|c| match *c {
            Candidate::Const(l, _) => Some(l.var()),
            _ => None,
        })
        .collect();
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut stack: Vec<u32> = guards
        .iter()
        .rev()
        .filter_map(|c| match *c {
            Candidate::Const(l, _) => Some(l.var()),
            _ => None,
        })
        .collect();
    while let Some(v) = stack.pop() {
        if v == 0 || !seen.insert(v) {
            continue;
        }
        match aig.node(v) {
            Some(Node::And(a, b)) => {
                stack.push(b.var());
                stack.push(a.var());
            }
            // A guard latch is expanded whichever way it was first reached; any other latch
            // is a leaf.
            Some(Node::Latch(id)) if guard_vars.contains(&v) => {
                if let Some(l) = aig.latch(id) {
                    stack.push(l.next.var());
                }
            }
            Some(Node::Latch(_)) => {
                if !x_latch.contains(&v)
                    && let Some(&c) = consts.get(&v)
                {
                    out.push(Candidate::Const(Lit::new(v, false), c));
                }
            }
            Some(Node::Input(_)) | None => {}
        }
    }
    out
}

/// The simulation constants that keep the x latches at 0: the guards of the x sources.
///
/// An x latch is the x literal of a gold register bit (`rails`). Every x rail is structurally
/// 0 when the x rails it reads are, so with every x latch at 0 the next state of an x latch is
/// a function of the x sources alone (an index compared with the size of an array, the select
/// of an x constant) and of the value logic that gates them. In a state the reset reaches it is
/// 0, and simulation sees it constant. The walk starts at each next state, skips what is
/// constant once every x latch is 0, keeps each gate that `simulated` holds as a constant and
/// stops at a gate it does not; below a constant gate it follows only the inputs that explain
/// the constant (one 0 input of an AND at 0, both inputs of an AND at 1), so the value logic
/// that gates a source stays out. Of the walked gates it keeps the sources: a gate whose
/// constant follows from walked gates below it (the x rails between a source and the x latches)
/// is dropped, since it holds whenever they do. A
/// guard such as `index < size` is inductive with the counter that steps the index, and with
/// it `gx == 0`; a guard that is false is dropped by the induction like any candidate. In walk
/// order, without repeats. One pass over the AIG for the constants, one over the cones and one
/// over the walked gates: `O(size)`.
#[must_use]
pub fn x_guards(aig: &Aig, rails: &RailMap, simulated: &[Candidate]) -> Vec<Candidate> {
    let n = aig.num_vars() as usize + 1;
    let mut x_latch = vec![false; n];
    for (_, x) in rails.iter() {
        if !x.is_negated() && matches!(aig.node(x.var()), Some(Node::Latch(_))) {
            x_latch[x.var() as usize] = true;
        }
    }
    // The simulation constant of each variable (its value, not that of the literal).
    let mut sim: Vec<Option<bool>> = vec![None; n];
    for c in simulated {
        if let Candidate::Const(l, v) = *c
            && let Some(slot) = sim.get_mut(l.var() as usize)
        {
            *slot = Some(v ^ l.is_negated());
        }
    }
    // The value of each variable when every x latch is 0: Some(constant) or None.
    let mut val: Vec<Option<bool>> = vec![None; n];
    val[0] = Some(false);
    let lit = |t: &[Option<bool>], l: Lit| t[l.var() as usize].map(|v| v ^ l.is_negated());
    for v in 1..n {
        val[v] = match aig.node(u32::try_from(v).unwrap_or(u32::MAX)) {
            Some(Node::Latch(_)) if x_latch[v] => Some(false),
            Some(Node::And(a, b)) => match (lit(&val, a), lit(&val, b)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            _ => None,
        };
    }
    let mut seen = vec![false; n];
    let mut out = Vec::new();
    let mut stack: Vec<u32> = aig
        .latches()
        .iter()
        .filter(|l| x_latch[l.var as usize])
        .map(|l| l.next.var())
        .rev()
        .collect();
    while let Some(v) = stack.pop() {
        let k = v as usize;
        if seen[k] || val[k].is_some() {
            continue;
        }
        seen[k] = true;
        // A gate that simulation does not see constant explains nothing: the x it gates is
        // reached from reset, and so is every gate below it.
        let Some(c) = sim[k] else {
            continue;
        };
        out.push(Candidate::Const(Lit::new(v, false), c));
        if let Some(Node::And(a, b)) = aig.node(v) {
            let open = |l: Lit| lit(&val, l).is_none();
            if c {
                // An AND at 1: both inputs are 1.
                for l in [b, a] {
                    if open(l) {
                        stack.push(l.var());
                    }
                }
            } else if let Some(l) = [a, b]
                .into_iter()
                .find(|&l| open(l) && lit(&sim, l) == Some(false))
            {
                // An AND at 0: one input at 0 explains it.
                stack.push(l.var());
            }
        }
    }
    // Keep the sources: a gate whose constant follows from walked gates below it (an AND at 0
    // with a walked input at 0, an AND at 1 whose open inputs are walked at 1) holds once
    // they do, so it adds no strength. These are the x rails between a source and the x
    // latches, one per register bit (ibex: 22,425 walked gates, 86 sources).
    let mut walked = vec![false; n];
    for c in &out {
        if let Candidate::Const(l, _) = *c {
            walked[l.var() as usize] = true;
        }
    }
    let below = |input: Lit, want: bool| {
        lit(&val, input) == Some(want)
            || (walked[input.var() as usize] && lit(&sim, input) == Some(want))
    };
    out.retain(|cand| {
        let Candidate::Const(gate, one) = *cand else {
            return true;
        };
        let Some(Node::And(left, right)) = aig.node(gate.var()) else {
            return true;
        };
        let implied = if one {
            below(left, true) && below(right, true)
        } else {
            // A walked gate has no input at 0 once every x latch is 0, so `below` sees only
            // walked inputs here.
            below(left, false) || below(right, false)
        };
        !implied
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SearchBudget;
    use crate::induct::induct;
    use sc_equiv_aig::{Init, Lit};
    use std::time::Duration;

    struct D {
        aig: Aig,
        ids: Vec<LatchId>,
        first: sc_equiv_aig::Lit,
    }

    /// `n` latches that hold their reset value (latch `i` starts at `init[i]`), and `first`.
    fn design(init: &[bool]) -> D {
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, sc_equiv_aig::Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = init
            .iter()
            .enumerate()
            .map(|(i, &v)| b.latch(format!("l{i}"), if v { Init::One } else { Init::Zero }))
            .collect();
        for &id in &ids {
            let l = b.latch_lit(id);
            b.set_next(id, l);
        }
        b.bad("never", sc_equiv_aig::Lit::FALSE);
        D {
            aig: b.finish().unwrap_or_else(|e| panic!("{e}")),
            ids,
            first,
        }
    }

    fn table(d: &D, entries: &[(usize, Side, &str)]) -> NameTable {
        let mut t = NameTable::new();
        for &(i, s, n) in entries {
            t.insert(d.ids[i], s, n);
        }
        t
    }

    fn eq(d: &D, g: usize, i: usize) -> Candidate {
        let l = |k: usize| d.aig.latch_lit(d.ids[k]).unwrap_or_else(|| panic!("latch"));
        Candidate::Equal(l(g), l(i))
    }

    fn inv(d: &D, g: usize, i: usize) -> Candidate {
        let l = |k: usize| d.aig.latch_lit(d.ids[k]).unwrap_or_else(|| panic!("latch"));
        Candidate::Inverse(l(g), l(i))
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "the type of the polarity argument"
    )]
    fn plain(_: LatchId) -> Option<bool> {
        Some(false)
    }

    use Side::{Gold as G, Impl as I};

    #[test]
    fn pairs_through_hierarchy() {
        let d = design(&[false; 5]);
        let t = table(
            &d,
            &[
                (0, G, "u0.q[3]"),
                (1, I, "u0.q_reg[3]"),
                (2, G, "u0.u1.q[0]"),
                (3, I, "u1.u1.q_reg[0]"),
                (4, I, "u0.u1.q_reg[0]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1), eq(&d, 2, 4)]);
        assert_eq!(r.stats.paired, 2);
        assert_eq!(r.stats.unmatched_impl, 1);
    }

    #[test]
    fn unmatched_names_are_listed_with_the_gold_stems_of_their_instance() {
        let d = design(&[false; 4]);
        let t = table(
            &d,
            &[
                (0, G, "u0.q[3]"),
                (1, I, "u0.q_reg[3]"),
                (2, G, "u0.acc[1][7]"),
                (3, I, "u0.acc_reg[15]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(
            r.unmatched.render(),
            "register-unmatched 1\n\
             limits\tstems=200\texamples=4\tnear=8\n\
             impl-total\t1\t1\n\
             impl\tu0.acc_reg\t1\tu0.acc_reg[15]\n\
             near\tu0.acc_reg\tu0.acc\t1\n\
             gold-total\t1\t1\n\
             gold\tu0.acc\t1\tu0.acc[1][7]\n"
        );
    }

    #[test]
    fn scalar_and_vector_do_not_mix() {
        // `v` is two bits wide, so the scalar `v_reg` is neither bit.
        let d = design(&[false; 7]);
        let t = table(
            &d,
            &[
                (0, G, "en"),
                (1, I, "en_reg"),
                (2, G, "v[0]"),
                (3, I, "v_reg"),
                (4, G, "w"),
                (5, I, "w_reg[0]"),
                (6, G, "v[1]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1)]);
        assert_eq!(r.stats.unmatched_gold, 3);
        assert_eq!(r.stats.unmatched_impl, 2);
    }

    #[test]
    fn array_elements_pair_by_both_indices() {
        let d = design(&[false; 6]);
        let t = table(
            &d,
            &[
                (0, G, "rf[2][5]"),
                (1, I, "rf_reg[2][5]"),
                (2, G, "rf[5][2]"),
                (3, I, "rf_reg[2][5]"),
                (4, G, "m[1]"),
                (5, I, "m_reg[0][1]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        // rf[2][5] has two flops of one name: ambiguous. m[1] is a vector bit, not an element.
        assert_eq!(r.candidates, Vec::new());
        assert_eq!(r.stats.ambiguous_names, 1);

        let t = table(
            &d,
            &[
                (0, G, "rf[2][5]"),
                (1, I, "rf_reg[2][5]"),
                (2, G, "rf[5][2]"),
                (3, I, "rf_reg[5][2]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1), eq(&d, 2, 3)]);
    }

    #[test]
    fn struct_fields_are_dotted_pieces() {
        let d = design(&[false; 3]);
        let t = table(
            &d,
            &[
                (0, G, "u0.st.f[2]"),
                (1, I, "u0.st.f_reg[2]"),
                (2, I, "u0.st_f_reg[2]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1)]);
        assert_eq!(r.stats.unmatched_impl, 1);
    }

    /// A register of a packed struct type: gold names its bits by member
    /// (`dcsr_q[31:0].cause[6]`, the CSR `dcsr_q` of cv32e40p), synthesis names its flops by
    /// vector bit (`dcsr_q_reg[6]`). The flat name of the table pairs them; without it the bits
    /// stay unpaired.
    #[test]
    fn struct_registers_pair_by_their_vector_bit() {
        let d = design(&[false; 6]);
        let names = [
            (0, G, "cs.dcsr_q[31:0].cause[6]"),
            (1, I, "cs.dcsr_q_reg[6]"),
            (2, G, "cs.dcsr_q[31:0].step"),
            (3, I, "cs.dcsr_q_reg[2]"),
            (4, G, "cs.dcsr_q[31:0].prv[0]"),
            (5, I, "cs.dcsr_q_reg[0]"),
        ];
        let mut t = table(&d, &names);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, Vec::new());
        assert_eq!((r.stats.unmatched_gold, r.stats.unmatched_impl), (3, 3));

        for (k, flat) in [
            (0, "cs.dcsr_q[6]"),
            (2, "cs.dcsr_q[2]"),
            (4, "cs.dcsr_q[0]"),
        ] {
            t.insert_flat(d.ids[k], flat);
        }
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1), eq(&d, 2, 3), eq(&d, 4, 5)]);
        assert_eq!(r.stats.paired, 3);
        assert_eq!((r.stats.unmatched_gold, r.stats.unmatched_impl), (0, 0));
    }

    /// A register of two packed ranges (`mem_q[7:0][440:0]`): gold names a bit by one index per
    /// range, synthesis by the flat vector bit (`mem_q_reg[822]`). The flat name pairs them; the
    /// leading unpacked indexes of `btb_q[3][1][33]` pair by the name itself.
    #[test]
    fn packed_range_registers_pair_by_their_flat_bit() {
        let d = design(&[false; 6]);
        let names = [
            (0, G, "u.mem_q[1][381]"),
            (1, I, "u.mem_q_reg[822]"),
            (2, G, "u.issue_q[0][7]"),
            (3, I, "u.issue_q_reg[7]"),
            (4, G, "btb_q[3][1][33]"),
            (5, I, "btb_q_reg[3][1][33]"),
        ];
        let mut t = table(&d, &names);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 4, 5)]);
        assert_eq!((r.stats.unmatched_gold, r.stats.unmatched_impl), (2, 2));

        t.insert_flat(d.ids[0], "u.mem_q[822]");
        t.insert_flat(d.ids[2], "u.issue_q[7]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1), eq(&d, 2, 3), eq(&d, 4, 5)]);
        assert_eq!((r.stats.unmatched_gold, r.stats.unmatched_impl), (0, 0));
    }

    /// One element of an unpacked array is left (`out_q[1][63]`, flop `out_q_reg[63]`): the
    /// flat name pairs them. With both elements kept the flops keep their indexes and the two
    /// gold bits do not claim one name; two gold registers that claim `out_q[63]` and one flop
    /// of that name are ambiguous: no pair.
    #[test]
    fn one_element_of_an_unpacked_array_pairs_by_the_range_index() {
        let d = design(&[false; 2]);
        let names = [(0, G, "u.out_q[1][63]"), (1, I, "u.out_q_reg[63]")];
        let mut t = table(&d, &names);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, Vec::new());
        assert_eq!((r.stats.unmatched_gold, r.stats.unmatched_impl), (1, 1));
        t.insert_flat(d.ids[0], "u.out_q[63]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1)]);
        assert_eq!((r.stats.unmatched_gold, r.stats.unmatched_impl), (0, 0));

        // Both elements kept: the flops carry the element index and pair by name.
        let d = design(&[false; 4]);
        let mut t = table(
            &d,
            &[
                (0, G, "o[0][5]"),
                (1, G, "o[1][5]"),
                (2, I, "o_reg[0][5]"),
                (3, I, "o_reg[1][5]"),
            ],
        );
        t.insert_flat(d.ids[0], "o[5]");
        t.insert_flat(d.ids[1], "o[5]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 2), eq(&d, 1, 3)]);

        // Two elements claim `o[5]` and one flop `o_reg[5]` names it: ambiguous, no pair.
        let d = design(&[false; 3]);
        let mut t = table(
            &d,
            &[(0, G, "o[0][5]"), (1, G, "o[1][5]"), (2, I, "o_reg[5]")],
        );
        t.insert_flat(d.ids[0], "o[5]");
        t.insert_flat(d.ids[1], "o[5]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, Vec::new());
        assert_eq!(r.stats.ambiguous_names, 1);
        assert_eq!(r.stats.ambiguous_gold, 2);
    }

    /// A flat name that another gold bit holds as its own name is two claims on one key: no
    /// pair, never a guess.
    #[test]
    fn a_flat_name_that_clashes_is_ambiguous() {
        let d = design(&[false; 3]);
        let mut t = table(
            &d,
            &[(0, G, "s_q[1:0].a"), (1, G, "s_q[1]"), (2, I, "s_q_reg[1]")],
        );
        t.insert_flat(d.ids[0], "s_q[1]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, Vec::new());
        assert_eq!(r.stats.ambiguous_names, 1);
    }

    #[test]
    fn renamed_flop_gets_no_pair_and_stays_sound() {
        // Gold `q` starts at 0, the flop `q_r0` at 1 (a different function): no pair, and the
        // wrongly named `q_reg` flop's pair is dropped by induction.
        let d = design(&[false, true, true]);
        let t = table(&d, &[(0, G, "q[0]"), (1, I, "q_r0[0]")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, Vec::new());
        assert_eq!(r.stats.unmatched_impl, 1);
        assert_eq!(r.stats.unmatched_gold, 1);
        let t = table(&d, &[(0, G, "q[0]"), (2, I, "q_reg[0]")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 2)]);
        let b = SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(10),
            rounds: 50,
        };
        let out = induct(&d.aig, &RailMap::new(), d.first, r.candidates, &b);
        assert_eq!(out.lemmas, Vec::new());
    }

    #[test]
    fn inverted_flop_carries_polarity() {
        let d = design(&[false, true]);
        let t = table(&d, &[(0, G, "q"), (1, I, "q_reg")]);
        let r = register_pairs(&d.aig, &t, &|_| Some(true));
        assert_eq!(r.candidates, vec![inv(&d, 0, 1)]);
        let r = register_pairs(&d.aig, &t, &|_| Some(false));
        assert_eq!(r.candidates, vec![eq(&d, 0, 1)]);
        // Unknown polarity: both are proposed and induction keeps the true one.
        let r = register_pairs(&d.aig, &t, &|_| None);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1), inv(&d, 0, 1)]);
        assert_eq!(r.stats.paired, 1);
        let b = SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(10),
            rounds: 50,
        };
        let out = induct(&d.aig, &RailMap::new(), d.first, r.candidates, &b);
        assert_eq!(out.lemmas, vec![inv(&d, 0, 1)]);
    }

    /// A three-entry array read through a two-bit pointer `p` that counts 0, 1, 2, 0: gold
    /// reads x at `p == 3`, which no reachable state has. The register `d` takes the read
    /// (x rail `dx`), the flop `d_reg` of the netlist reads the input. Returns the AIG, the
    /// rails, the names, `first`, `dx` and the gate `p == 3`.
    #[allow(clippy::type_complexity, reason = "a test design and its parts")]
    fn fifo_read() -> (Aig, RailMap, NameTable, Lit, Lit, Lit) {
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let inc = b.input("inc");
        let din = b.input("din");
        let or = |b: &mut sc_equiv_aig::AigBuilder, x: Lit, y: Lit| !b.and(!x, !y);
        let xor = |b: &mut sc_equiv_aig::AigBuilder, x: Lit, y: Lit| {
            let both = b.and(x, y);
            let none = b.and(!x, !y);
            b.and(!both, !none)
        };
        let mux = |b: &mut sc_equiv_aig::AigBuilder, s: Lit, t: Lit, e: Lit| {
            let st = b.and(s, t);
            let se = b.and(!s, e);
            or(b, st, se)
        };
        // A wrapping pointer: p + 1, or 0 after 2.
        let counter = |b: &mut sc_equiv_aig::AigBuilder, n0: &str, n1: &str| {
            let (l0, l1) = (b.latch(n0, Init::Zero), b.latch(n1, Init::Zero));
            let (p0, p1) = (b.latch_lit(l0), b.latch_lit(l1));
            let at2 = b.and(p1, !p0);
            let s1 = xor(b, p1, p0);
            let w0 = b.and(!at2, !p0);
            let w1 = b.and(!at2, s1);
            let x0 = mux(b, inc, w0, p0);
            let x1 = mux(b, inc, w1, p1);
            b.set_next(l0, x0);
            b.set_next(l1, x1);
            (l0, l1, p0, p1)
        };
        let (g0, g1, p0, p1) = counter(&mut b, "p0", "p1");
        let (i0, i1, _, _) = counter(&mut b, "q0", "q1");
        let d = b.latch("d", Init::Zero);
        let dx = b.latch("dx", Init::Zero);
        let e = b.latch("e", Init::Zero);
        b.set_next(d, din);
        let out_of_range = b.and(p0, p1);
        b.set_next(dx, out_of_range);
        b.set_next(e, din);
        let (dl, dxl, el) = (b.latch_lit(d), b.latch_lit(dx), b.latch_lit(e));
        let differ = xor(&mut b, dl, el);
        let bad = b.and(!dxl, differ);
        b.bad("out", bad);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(dl, dxl);
        let mut names = NameTable::new();
        for (id, side, name) in [
            (g0, G, "p[0]"),
            (g1, G, "p[1]"),
            (i0, I, "p_reg[0]"),
            (i1, I, "p_reg[1]"),
            (d, G, "d"),
            (e, I, "d_reg"),
        ] {
            names.insert(id, side, name);
        }
        (aig, rails, names, first, dxl, out_of_range)
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "the latches of a small design"
    )]
    fn copies_loaded_under_a_valid_bit_need_the_excused_equality() {
        // Gold reads its copy `b`, impl its `a_reg`; both start free and are loaded from the
        // same input when the valid bits are set. `a == b` is false after reset, so no
        // `Equal` candidate says it; `!v | a == b` and `!v | a == a_reg` are inductive.
        let (aig, names, first, [v, _, a, b, ar]) = crate::excused::tests::valid_pipe();
        let rails = RailMap::new();
        let s = seeds(&aig, &names, &rails, (8, 16, 7), SimScope::Cones);
        let paired = &s.candidates[..s.paired];
        let ab = Candidate::EqualWhen(a, b, v);
        let aar = Candidate::EqualWhen(a, ar, v);
        assert!(paired.contains(&ab) && paired.contains(&aar), "{paired:?}");
        assert_eq!(s.excused, 4);
        assert!(!s.simulated.contains(&Candidate::Equal(a, b)));
        let budget = SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(10),
            rounds: 50,
        };
        let out = induct(&aig, &rails, first, paired.to_vec(), &budget);
        assert_eq!(out.stopped, None);
        assert_eq!(out.proves, vec![0]);
        assert!(
            out.lemmas.contains(&ab) && out.lemmas.contains(&aar),
            "{:?}",
            out.lemmas
        );
        // The witness gives each lemma a bad `!first & v & a != b`: none fires on simulated
        // traces, where the copies differ before the first load.
        let w = crate::witness::witness(&aig, &out.lemmas, &rails, first, &out.proves)
            .unwrap_or_else(|e| panic!("{e:?}"));
        let model = crate::simulate::SimModel::new(&w);
        for lane in 0..64 {
            let ev = sc_equiv_aig::eval(&w, &crate::simulate::lane_trace_raw(&model, 3, 16, lane));
            for t in 0..16 {
                for (name, bad) in w.bads() {
                    assert!(!ev.value(t, *bad), "{name} at step {t}, lane {lane}");
                }
            }
        }
        // Without them the bad is not proved: a state with `v` set and `b != a_reg` steps to
        // a difference.
        let without: Vec<Candidate> = paired
            .iter()
            .copied()
            .filter(|c| !matches!(c, Candidate::EqualWhen(..)))
            .collect();
        let out = induct(&aig, &rails, first, without, &budget);
        assert_eq!(out.proves, Vec::<u32>::new());
    }

    #[test]
    fn an_x_source_guard_keeps_the_x_latch_at_0() {
        let (aig, rails, names, first, dx, out_of_range) = fifo_read();
        let s = seeds(&aig, &names, &rails, (8, 16, 7), SimScope::Cones);
        let guard = Candidate::Const(out_of_range, false);
        let paired = &s.candidates[..s.paired];
        assert!(paired.contains(&guard), "{paired:?}");
        assert_eq!(s.x_guards, 1);
        let b = SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(10),
            rounds: 50,
        };
        let zero = Candidate::Const(dx, false);
        let out = induct(&aig, &rails, first, paired.to_vec(), &b);
        assert!(out.lemmas.contains(&zero), "{:?}", out.lemmas);
        assert!(out.lemmas.contains(&guard), "{:?}", out.lemmas);
        // Without the guard, a state with `p == 3` makes `dx` 1: the lemma is dropped.
        let without: Vec<Candidate> = paired.iter().copied().filter(|c| *c != guard).collect();
        let out = induct(&aig, &rails, first, without, &b);
        assert!(!out.lemmas.contains(&zero), "{:?}", out.lemmas);
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "the latches of a small design"
    )]
    fn the_x_guards_skip_the_logic_that_gates_a_source() {
        let (aig, rails, _, _, _, out_of_range) = fifo_read();
        let sim = crate::signature::candidates_in(&aig, &rails, 8, 16, 7, SimScope::Cones);
        // `p == 3` is the next state of `dx` itself; its inputs `p0` and `p1` are not constant.
        assert_eq!(
            x_guards(&aig, &rails, &sim),
            vec![Candidate::Const(out_of_range, false)]
        );
        // With the read gated by `inc` the guard is the gate `p == 3` below the gate of `inc`;
        // the gate of `inc` follows from it and is not kept.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let inc = b.input("inc");
        let p = b.latch("p", Init::Zero);
        let q = b.latch("q", Init::Zero);
        let dx = b.latch("dx", Init::Zero);
        let d = b.latch("d", Init::Zero);
        let (pl, ql, dl, dxl) = (
            b.latch_lit(p),
            b.latch_lit(q),
            b.latch_lit(d),
            b.latch_lit(dx),
        );
        // p and q count 00, 01, 00: never both 1.
        let np = b_and(&mut b, inc, !pl, !ql);
        b.set_next(p, np);
        b.set_next(q, pl);
        // `r` follows `p` like `q`, so `p & r` is a simulation constant too, on the side that
        // gates the source: it explains nothing and must not become a guard.
        let r = b.latch("r", Init::Zero);
        b.set_next(r, pl);
        let rl = b.latch_lit(r);
        let pr = b.and(pl, rl);
        let both = b.and(pl, ql);
        let gate = b.and(inc, !pr);
        let gated = b.and(gate, both);
        b.set_next(dx, gated);
        b.set_next(d, inc);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(dl, dxl);
        let sim = crate::signature::candidates_in(&aig, &rails, 8, 16, 7, SimScope::Cones);
        assert!(sim.contains(&Candidate::Const(gated, false)), "{sim:?}");
        assert!(sim.contains(&Candidate::Const(pr, false)), "{sim:?}");
        assert_eq!(
            x_guards(&aig, &rails, &sim),
            vec![Candidate::Const(both, false)]
        );
        // No pair, so no `gx == 0`: one guard is more than the x lemmas it would serve.
        let s = seeds(&aig, &NameTable::new(), &rails, (8, 16, 7), SimScope::Cones);
        assert_eq!((s.x_zeros, s.x_guards), (0, 0));
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "the latches of a small design"
    )]
    fn a_select_guard_keeps_many_x_bits_without_their_x_rails() {
        // A `unique case` on a state whose two items `p` and `q` are never both 1: `p & q`
        // gives x. The x reaches eight registers, each through gates of its own; the guard is
        // the select condition, not the x rails between it and the registers.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let inc = b.input("inc");
        let p = b.latch("p", Init::Zero);
        let q = b.latch("q", Init::Zero);
        let (pl, ql) = (b.latch_lit(p), b.latch_lit(q));
        // p and q count 00, 10, 01, 00: never both 1, inductively.
        let np = b_and(&mut b, inc, !pl, !ql);
        b.set_next(p, np);
        b.set_next(q, pl);
        let both = b.and(pl, ql);
        let mut rails = RailMap::new();
        let mut names = NameTable::new();
        let mut zeros = Vec::new();
        let mut bad = Lit::FALSE;
        for i in 0..8 {
            let din = b.input(format!("din{i}"));
            let hold = b.input(format!("hold{i}"));
            let d = b.latch(format!("d[{i}]"), Init::Zero);
            let dx = b.latch(format!("dx[{i}]"), Init::Zero);
            let e = b.latch(format!("d_reg[{i}]"), Init::Zero);
            let (dl, dxl, el) = (b.latch_lit(d), b.latch_lit(dx), b.latch_lit(e));
            b.set_next(d, din);
            b.set_next(e, din);
            // The x rail of bit i: the select x where `din` is 1, or the old x where `hold` is.
            let born = b.and(both, din);
            let kept = b.and(dxl, hold);
            let next = !b.and(!born, !kept);
            b.set_next(dx, next);
            let same = !b.and(dl, !el);
            let other = !b.and(!dl, el);
            let differ = !b.and(same, other);
            let miss = b.and(!dxl, differ);
            bad = !b.and(!bad, !miss);
            rails.insert(dl, dxl);
            names.insert(d, G, format!("d[{i}]"));
            names.insert(e, I, format!("d_reg[{i}]"));
            zeros.push(Candidate::Const(dxl, false));
        }
        b.bad("out", bad);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let s = seeds(&aig, &names, &rails, (8, 16, 7), SimScope::Cones);
        let guard = Candidate::Const(both, false);
        let paired = &s.candidates[..s.paired];
        assert_eq!((s.x_zeros, s.x_guards), (8, 1));
        assert!(paired.contains(&guard), "{paired:?}");
        let budget = SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(10),
            rounds: 50,
        };
        let out = induct(&aig, &rails, first, paired.to_vec(), &budget);
        for z in zeros.iter().chain([&guard]) {
            assert!(out.lemmas.contains(z), "{z:?} not in {:?}", out.lemmas);
        }
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "a small design")]
    fn the_latches_of_two_guards_are_found_through_both_next_states() {
        // `l1 <= l2 & a1 & !xl & m` and `l2 <= l2 & a0`: both are guards and 0 in simulation.
        // `a0` (0 in simulation) is read by the next state of the guard `l2` only, and `l2` is
        // first met as a leaf of `l1`. `xl` is an x latch, `m` a leaf latch that is not
        // constant and whose own next state reads the constant `deep`: none of them, `l2` and
        // `l1` included, is a candidate, and `deep` is never reached.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let inc = b.input("inc");
        let [a0, a1, deep, m, xl, v, l1, l2] =
            ["a0", "a1", "deep", "m", "xl", "v", "l1", "l2"].map(|n| b.latch(n, Init::Zero));
        let lit = |b: &sc_equiv_aig::AigBuilder, id| b.latch_lit(id);
        let (a0l, a1l, deepl, ml, xll, vl, l1l, l2l) = (
            lit(&b, a0),
            lit(&b, a1),
            lit(&b, deep),
            lit(&b, m),
            lit(&b, xl),
            lit(&b, v),
            lit(&b, l1),
            lit(&b, l2),
        );
        let n = b.and(a0l, inc);
        b.set_next(a0, n);
        b.set_next(a1, inc);
        let n = b.and(deepl, inc);
        b.set_next(deep, n);
        let n = !b.and(!deepl, !inc);
        b.set_next(m, n);
        let n = b.and(xll, inc);
        b.set_next(xl, n);
        b.set_next(v, inc);
        let n = b.and(l2l, a0l);
        b.set_next(l2, n);
        let n = b.and(l2l, a1l);
        let k = b.and(!xll, ml);
        let n = b.and(n, k);
        b.set_next(l1, n);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(vl, xll);
        let sim = crate::signature::candidates_in(&aig, &rails, 8, 16, 7, SimScope::Cones);
        for l in [a0l, deepl, xll, l1l, l2l] {
            assert!(sim.contains(&Candidate::Const(l, false)), "{sim:?}");
        }
        let guards = [Candidate::Const(l1l, false), Candidate::Const(l2l, false)];
        assert_eq!(
            guard_latches(&aig, &rails, &sim, &guards),
            vec![Candidate::Const(a0l, false)]
        );
        // Either order of the guards gives the same set.
        let swapped = [guards[1], guards[0]];
        assert_eq!(
            guard_latches(&aig, &rails, &sim, &swapped),
            vec![Candidate::Const(a0l, false)]
        );
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "a small design")]
    fn a_guard_that_reads_an_aligned_register_keeps_its_x_rails() {
        // A read of a three-row array at the index `a1 a0` is out of range at 3. `a0`, the low
        // bit of an aligned index, is always 0, and so is the latch `z` that follows `a1 & a0`
        // (a registered copy of the condition). The select gate is `z & a0 & a1`: the walk of
        // the guards stops at the latch `z`, which is 0 in simulation but not inductive alone,
        // and never reaches `a0` (the constant that `z` and the guard need), like the low bits
        // of `cl_offset_q` of cva6.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let inc = b.input("inc");
        let din = b.input("din");
        let a0 = b.latch("a0", Init::Zero);
        let a1 = b.latch("a1", Init::Zero);
        let z = b.latch("z", Init::Zero);
        let (a0l, a1l, zl) = (b.latch_lit(a0), b.latch_lit(a1), b.latch_lit(z));
        let na0 = b.and(a0l, inc);
        b.set_next(a0, na0);
        b.set_next(a1, inc);
        let nz = b.and(a1l, a0l);
        b.set_next(z, nz);
        let za0 = b.and(zl, a0l);
        let oor = b.and(za0, a1l);
        let d = b.latch("d", Init::Zero);
        let dx = b.latch("dx", Init::Zero);
        let e = b.latch("e", Init::Zero);
        b.set_next(d, din);
        b.set_next(dx, oor);
        b.set_next(e, din);
        let (dl, dxl, el) = (b.latch_lit(d), b.latch_lit(dx), b.latch_lit(e));
        let x = b.and(dl, !el);
        let y = b.and(!dl, el);
        let differ = !b.and(!x, !y);
        let bad = b.and(!dxl, differ);
        b.bad("out", bad);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(dl, dxl);
        let mut names = NameTable::new();
        names.insert(d, G, "d");
        names.insert(e, I, "d_reg");
        let s = seeds(&aig, &names, &rails, (8, 16, 7), SimScope::Cones);
        let paired = &s.candidates[..s.paired];
        let zero = Candidate::Const(dxl, false);
        let aligned = Candidate::Const(a0l, false);
        assert!(paired.contains(&zero), "{paired:?}");
        assert_eq!(s.x_guards, 1, "{paired:?}");
        let budget = SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(10),
            rounds: 50,
        };
        let out = induct(&aig, &rails, first, paired.to_vec(), &budget);
        // The constant of the aligned bit joins the paired loop, and `dx == 0` is kept.
        assert_eq!(s.x_guard_latches, 1, "{paired:?}");
        assert!(paired.contains(&aligned), "{paired:?}");
        assert!(out.lemmas.contains(&aligned), "{:?}", out.lemmas);
        assert!(out.lemmas.contains(&zero), "{:?}", out.lemmas);
    }

    fn b_and(b: &mut sc_equiv_aig::AigBuilder, x: Lit, y: Lit, z: Lit) -> Lit {
        let xy = b.and(x, y);
        b.and(xy, z)
    }

    #[test]
    fn a_gold_register_without_a_flop_that_holds_a_constant_joins_the_paired_loop() {
        // l0 and l1 pair; l2 and l4 are gold registers with no flop (their flops were replaced
        // by the constants they hold), l3 is no register. All hold their reset value.
        let d = design(&[false, false, false, false, true]);
        let t = table(
            &d,
            &[(0, G, "a"), (1, I, "a_reg"), (2, G, "b"), (4, G, "c")],
        );
        let s = seeds(&d.aig, &t, &RailMap::new(), (4, 8, 7), SimScope::Cones);
        let paired = &s.candidates[..s.paired];
        let l = |k: usize| d.aig.latch_lit(d.ids[k]).unwrap_or_else(|| panic!("latch"));
        assert!(paired.contains(&eq(&d, 0, 1)), "{paired:?}");
        assert!(
            paired.contains(&Candidate::Const(l(2), false)),
            "{paired:?}"
        );
        assert!(paired.contains(&Candidate::Const(l(4), true)), "{paired:?}");
        // The constant of a latch that is no gold register stays with the simulation.
        assert!(
            !paired.contains(&Candidate::Const(l(3), false)),
            "{paired:?}"
        );
        assert!(s.simulated.contains(&Candidate::Const(l(3), false)));
        assert_eq!(s.holds, 2);
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "a small design")]
    fn the_paired_loop_proves_a_pair_that_reads_a_held_gold_register() {
        // Gold `a` loads `d | h`, where the gold register `h` holds 0 and has no flop; the flop
        // `a_reg` loads `d`. The pair is inductive only with `h == 0`.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let d = b.input("d");
        let (a, i, h) = (
            b.latch("a", Init::Zero),
            b.latch("a_reg", Init::Zero),
            b.latch("h", Init::Zero),
        );
        let (al, il, hl) = (b.latch_lit(a), b.latch_lit(i), b.latch_lit(h));
        let next_a = !b.and(!d, !hl);
        b.set_next(a, next_a);
        b.set_next(i, d);
        b.set_next(h, hl);
        let differ = {
            let x = b.and(al, !il);
            let y = b.and(!al, il);
            !b.and(!x, !y)
        };
        b.bad("out", differ);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut names = NameTable::new();
        names.insert(a, G, "a");
        names.insert(i, I, "a_reg");
        names.insert(h, G, "h");
        let rails = RailMap::new();
        let s = seeds(&aig, &names, &rails, (8, 16, 7), SimScope::Cones);
        let budget = SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(10),
            rounds: 50,
        };
        let paired = s.candidates[..s.paired].to_vec();
        let out = induct(&aig, &rails, first, paired, &budget);
        assert_eq!(out.proves, vec![0], "{out:?}");
        assert!(out.lemmas.contains(&Candidate::Const(hl, false)));
        // Without the constant the pair is not inductive: the loop proves nothing.
        let without: Vec<Candidate> = s.candidates[..s.paired]
            .iter()
            .copied()
            .filter(|c| *c != Candidate::Const(hl, false))
            .collect();
        let out = induct(&aig, &rails, first, without, &budget);
        assert!(out.proves.is_empty(), "{out:?}");
    }

    #[test]
    fn the_x_latch_of_an_unpaired_gold_register_joins_with_it() {
        // l0 and l1 pair; l2 is the unpaired gold register with the x latch l3 (both 0), the
        // pair l4 and l5 only by exact name.
        let d = design(&[false; 6]);
        let t = table(
            &d,
            &[
                (0, G, "a"),
                (1, I, "a_reg"),
                (2, G, "b"),
                (4, G, "q\\x"),
                (5, I, "q\\x"),
            ],
        );
        let l = |k: usize| d.aig.latch_lit(d.ids[k]).unwrap_or_else(|| panic!("latch"));
        let mut rails = RailMap::new();
        rails.insert(l(2), l(3));
        let s = seeds(&d.aig, &t, &rails, (4, 8, 7), SimScope::Cones);
        let paired = &s.candidates[..s.paired];
        assert!(
            paired.contains(&Candidate::Const(l(2), false)),
            "{paired:?}"
        );
        assert!(
            paired.contains(&Candidate::Const(l(3), false)),
            "{paired:?}"
        );
        // The name pair is covered: its constants stay with the simulation.
        assert!(
            !paired.contains(&Candidate::Const(l(4), false)),
            "{paired:?}"
        );
        assert_eq!(s.holds, 2);
    }

    #[test]
    fn ambiguous_names_give_no_pair() {
        let d = design(&[false; 7]);
        // Two flops claim `foo`: `foo_reg` and `foo__reg` (the clash name) with no gold `foo_`.
        let t = table(&d, &[(0, G, "foo"), (1, I, "foo_reg"), (2, I, "foo__reg")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, Vec::new());
        assert_eq!(r.stats.ambiguous_names, 1);
        assert_eq!(r.stats.ambiguous_impl, 2);
        // Two gold bits of one name.
        let t = table(&d, &[(0, G, "bar"), (1, G, "bar"), (2, I, "bar_reg")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, Vec::new());
        assert_eq!(r.stats.ambiguous_gold, 2);
        assert_eq!(r.stats.ambiguous_impl, 1);
        // With both `foo` and `foo_` in gold, each flop takes its own register.
        let t = table(
            &d,
            &[
                (0, G, "foo"),
                (1, G, "foo_"),
                (2, I, "foo_reg"),
                (3, I, "foo__reg"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 2), eq(&d, 1, 3)]);
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "a small test design")]
    fn the_pair_stage_gets_x_zeros_and_register_classes() {
        // Gold `q` (x latch `q.x`), impl `q_reg`, and two gold copies `a`, `b` of an input
        // that no flop pairs with. The pairs come with `q.x == 0` and `a == b`; the simulation
        // constants of other latches stay with the other simulation candidates.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, sc_equiv_aig::Lit::FALSE);
        let i = b.input("i");
        let ids: Vec<LatchId> = ["q", "q.x", "q_reg", "a", "b", "k"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        for k in [0, 1, 2, 5] {
            b.set_next(ids[k], l[k]);
        }
        b.set_next(ids[3], i);
        b.set_next(ids[4], i);
        b.bad("never", sc_equiv_aig::Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut t = NameTable::new();
        for (k, side, n) in [
            (0, G, "q"),
            (2, I, "q_reg"),
            (3, G, "a"),
            (4, G, "b"),
            (5, I, "k"),
        ] {
            t.insert(ids[k], side, n);
        }
        let mut rails = RailMap::new();
        rails.insert(l[0], l[1]);
        let s = seeds(&aig, &t, &rails, (4, 8, 1), SimScope::Latches);
        assert_eq!((s.x_zeros, s.reg_classes), (1, 1));
        assert_eq!(
            s.candidates[..s.paired].to_vec(),
            vec![
                Candidate::Equal(l[0], l[2]),
                Candidate::Const(l[1], false),
                Candidate::Equal(l[3], l[4]),
            ]
        );
        assert!(s.simulated.contains(&Candidate::Const(l[5], false)));
        assert!(!s.candidates[..s.paired].contains(&Candidate::Const(l[5], false)));
    }

    #[test]
    fn one_bit_vector_pairs_with_a_scalar_flop() {
        // `st[0]` is the only bit of `st`: the scalar flop `st_reg` is that bit. `w` has two
        // bits, so the scalar `w_reg` names neither.
        let d = design(&[false; 5]);
        let t = table(
            &d,
            &[
                (0, G, "u0.st[0]"),
                (1, I, "u0.st_reg"),
                (2, G, "u0.w[0]"),
                (3, G, "u0.w[1]"),
                (4, I, "u0.w_reg"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1)]);
        assert_eq!((r.stats.unmatched_gold, r.stats.unmatched_impl), (2, 1));
    }

    #[test]
    fn clash_name_falls_back_without_underscore() {
        let d = design(&[false; 2]);
        let t = table(&d, &[(0, G, "u0.foo[1]"), (1, I, "u0.foo__reg[1]")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1)]);
    }

    #[test]
    fn escaped_netlist_names_read_like_plain_ones() {
        let d = design(&[false; 2]);
        let t = table(&d, &[(0, G, "u0.q[3]"), (1, I, "u0.q_reg\\[3\\]")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1)]);
    }

    #[test]
    fn unreadable_names_are_counted() {
        let d = design(&[false; 5]);
        let t = table(
            &d,
            &[
                (0, G, "q[7:0]"),
                (1, G, "u0."),
                (2, I, "_reg[1]"),
                (3, I, "q_reg[x]"),
                (4, I, "clkgate"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, Vec::new());
        assert_eq!(r.stats.gold_unreadable, 2);
        assert_eq!(r.stats.impl_unreadable, 1);
        assert_eq!(r.stats.unmatched_impl, 2);
    }

    #[test]
    fn net_names_pair_as_they_stand_and_through_escapes() {
        let d = design(&[false; 4]);
        let t = table(
            &d,
            &[
                (0, G, "u_core.csr.mtvec[8]"),
                (1, I, "u_core\\.csr\\.mtvec[8]"),
                (2, G, "u_core.fetch_q[2]"),
                (3, I, "u_core.fetch_q[2]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r.candidates, vec![eq(&d, 0, 1), eq(&d, 2, 3)]);
    }

    #[test]
    fn counts_add_up() {
        let d = design(&[false; 8]);
        let t = table(
            &d,
            &[
                (0, G, "a[0]"),
                (1, G, "a[1]"),
                (2, G, "b"),
                (3, G, "b"),
                (4, G, "only"),
                (5, I, "a_reg[0]"),
                (6, I, "b_reg"),
                (7, I, "z_reg"),
            ],
        );
        let s = register_pairs(&d.aig, &t, &plain).stats;
        assert_eq!(
            s.gold_bits - s.gold_unreadable,
            s.paired + s.ambiguous_gold + s.unmatched_gold
        );
        assert_eq!(
            s.impl_bits - s.impl_unreadable,
            s.paired + s.ambiguous_impl + s.unmatched_impl
        );
        assert_eq!(
            (
                s.paired,
                s.ambiguous_gold,
                s.unmatched_gold,
                s.unmatched_impl
            ),
            (1, 2, 2, 1)
        );
    }

    #[test]
    fn seed_candidates_merge_without_duplicates() {
        let d = design(&[false; 4]);
        let t = table(
            &d,
            &[(0, G, "q"), (1, I, "q_reg"), (2, G, "same"), (3, I, "same")],
        );
        let c = seed_candidates(&d.aig, &t, &RailMap::new(), (0, 0, 1));
        assert_eq!(c, vec![eq(&d, 2, 3), eq(&d, 0, 1)]);
        // The polarity comes from the name table.
        let mut t2 = t.clone();
        t2.mark_inverted(d.ids[1]);
        let c = seed_candidates(&d.aig, &t2, &RailMap::new(), (0, 0, 1));
        assert_eq!(c, vec![eq(&d, 2, 3), inv(&d, 0, 1)]);
        let again = seed_candidates(&d.aig, &t2, &RailMap::new(), (0, 0, 1));
        assert_eq!(c, again);
        // The counts are those of each source before repeats are dropped.
        let s = seeds(&d.aig, &t2, &RailMap::new(), (0, 0, 1), SimScope::Nodes);
        assert_eq!(s.candidates, c);
        assert_eq!((s.names, s.registers, s.sim), (1, 2, 0));
        assert_eq!(s.reg_stats.paired, 2);
        assert_eq!(s.paired, 2);
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "the fixture names")]
    fn the_record_seeds_candidates_that_simulation_does_not_give() {
        use crate::record::{HEADER, parse};
        let d = design(&[false; 4]);
        let t = table(
            &d,
            &[
                (0, G, "u.a[0]"),
                (1, G, "u.b[0]"),
                (2, G, "u.c[0]"),
                (3, I, "w"),
            ],
        );
        let none = seeds_with(&d.aig, &t, &RailMap::new(), (0, 0, 1), SimScope::Nodes, &[]);
        assert!(
            none.candidates.is_empty(),
            "simulation proposes nothing here"
        );
        let rec = parse(
            format!(
                "{HEADER}\nmerge u/a[0] u/b[0] inverted\nconst u/c[0] 1\nconst nothere[0] 0\nmerge u/a[0] u/a[0] same\nfrob\n"
            )
            .as_bytes(),
        );
        let s = seeds_with_record(
            &d.aig,
            &t,
            &RailMap::new(),
            (0, 0, 1),
            SimScope::Nodes,
            &[],
            Some(&rec),
        );
        let l = |k: usize| d.aig.latch_lit(d.ids[k]).unwrap_or_else(|| panic!("latch"));
        assert_eq!(
            s.candidates,
            vec![Candidate::Const(l(2), true), inv(&d, 0, 1)]
        );
        assert_eq!((s.record_const, s.record_merge), (1, 1));
        // The unknown name and the merge of a bit with itself.
        assert_eq!(s.record_unpaired, 2);
        assert_eq!(rec.notes.unknown_kind, 1);
        // The flat name with `/` between instances pairs with the dotted gold name, and only the
        // gold name itself: the name of a flop of the register (`u/c_reg[0]`) is no gold bit.
        let flop = parse(format!("{HEADER}\nconst u/c_reg[0] 1\n").as_bytes());
        let none = seeds_with_record(
            &d.aig,
            &t,
            &RailMap::new(),
            (0, 0, 1),
            SimScope::Nodes,
            &[],
            Some(&flop),
        );
        assert_eq!((none.record_const, none.record_unpaired), (0, 1));
        let by_path = parse(format!("{HEADER}\nconst u/c[0] 1\n").as_bytes());
        let pathed = seeds_with_record(
            &d.aig,
            &t,
            &RailMap::new(),
            (0, 0, 1),
            SimScope::Nodes,
            &[],
            Some(&by_path),
        );
        assert_eq!(pathed.candidates, vec![Candidate::Const(l(2), true)]);
        // The record comes in the paired part.
        assert_eq!(s.paired, 2);
    }
}
