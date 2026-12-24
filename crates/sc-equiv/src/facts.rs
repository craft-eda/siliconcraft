//! The facts of the RTL mapping (`sc_equiv_model::facts`) as candidate lemmas of the search:
//! each fact of a module is put on the gold value latches of every instance of the module
//! in the miter, then on the literals of the search AIG. The clauses of a fact are computed
//! once per module fact (`sc_equiv_search::rtl::template`) and instantiated per instance.
//! Nothing here is trusted: the induction keeps a candidate only if it proves it, and the
//! certificate checks every lemma it keeps.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use sc_equiv_aig::aig::Lit;
use sc_equiv_aig::names::Side;
use sc_equiv_model::facts::{Fact, FactKind, Facts};
use sc_equiv_model::ir::{Bit4, Bits4, ModuleId};
use sc_equiv_model::miter::{Miter, RegBitRef};
use sc_equiv_search::candidate::Candidate;
use sc_equiv_search::prune::Reduced;
use sc_equiv_search::regpair::MAX_RTL_CANDIDATES;
use sc_equiv_search::rtl::{instantiate, template};

/// The candidates of the facts, with what they came from.
#[derive(Clone, Debug, Default)]
pub struct Expanded {
    /// The candidates in search literals, without repeats, in the order of the modules, their
    /// facts, the instances and the clauses.
    pub candidates: Vec<Candidate>,
    /// For each candidate, the index of its fact in `facts`.
    pub origin: Vec<usize>,
    /// Each fact of the model: its module, kind and source, with the instances it was put on
    /// and the candidates it gave (before the search drops repeats with other sources).
    pub facts: Vec<FactRow>,
    /// Facts whose clauses could not be computed (wider than the caps of the search).
    pub too_wide: u64,
    /// Clauses not put on an instance because a position has no literal (a gold bit without a
    /// value latch, or a latch outside the cone of the search AIG).
    pub clauses_without_lits: u64,
    /// Clauses not put on an instance because [`MAX_RTL_CANDIDATES`] candidates were made
    /// already: the expansion stops there, so its work is bounded by the cap and the instances.
    pub capped: u64,
}

/// One fact of the model and what it gave.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FactRow {
    /// The module.
    pub module: ModuleId,
    /// The kind.
    pub kind: FactKind,
    /// The construct.
    pub source: String,
    /// The instances of the module.
    pub instances: u64,
    /// The candidates it gave.
    pub proposed: u64,
}

/// The first register of each instance in the flattened design, by module, in flat order. `origins` has
/// the module of each register and its position there.
pub(crate) fn first_registers(origins: &[(ModuleId, u32)]) -> BTreeMap<ModuleId, Vec<u32>> {
    let mut bases: BTreeMap<ModuleId, Vec<u32>> = BTreeMap::new();
    for (i, &(module, local)) in origins.iter().enumerate() {
        if local == 0 {
            bases
                .entry(module)
                .or_default()
                .push(u32::try_from(i).unwrap_or(u32::MAX));
        }
    }
    bases
}

/// The cubes of a fact with `None` for a bit of either value.
pub(crate) fn cubes(f: &Fact) -> Vec<Vec<Option<bool>>> {
    let bit = |b: &Bit4| match b {
        Bit4::Zero => Some(false),
        Bit4::One => Some(true),
        Bit4::X | Bit4::Z => None,
    };
    let cube = |c: &Bits4| c.bits().iter().map(bit).collect();
    f.allowed.iter().map(cube).collect()
}

/// Puts the facts of the gold model on the search AIG `red` of the miter `m`. A flat gold
/// register `i` with origin `(module, local)` belongs to the instance whose first register is
/// `i - local` (the flattening keeps the registers of a path together, in module order).
/// At most [`MAX_RTL_CANDIDATES`] candidates, the cap of the paired loop, in both modes.
/// Serial: one pass over the facts and the instances of their modules, bounded by the cap and
/// small next to the simulation and induction around it.
/// `O(facts * template + instances)` beyond the clauses it makes.
#[must_use]
pub fn expand(m: &Miter, facts: &Facts, red: &Reduced) -> Expanded {
    let mut gold: BTreeMap<RegBitRef, Lit> = BTreeMap::new();
    for (&lit, &(side, r)) in &m.reg_bits {
        if side == Side::Gold {
            gold.insert(r, lit);
        }
    }
    let bases = first_registers(&m.gold_reg_origins);
    let mut out = Expanded::default();
    let mut seen: HashSet<Candidate> = HashSet::new();
    for (mi, module_facts) in facts.modules.iter().enumerate() {
        let module = ModuleId(u32::try_from(mi).unwrap_or(u32::MAX));
        let inst = bases.get(&module).map_or(&[][..], Vec::as_slice);
        for f in module_facts {
            let row = out.facts.len();
            out.facts.push(FactRow {
                module,
                kind: f.kind,
                source: f.source.clone(),
                instances: inst.len() as u64,
                proposed: 0,
            });
            let Ok(clauses) = template(f.bits.len(), &cubes(f)) else {
                out.too_wide += 1;
                continue;
            };
            for &base in inst {
                if out.candidates.len() >= MAX_RTL_CANDIDATES {
                    out.capped += clauses.len() as u64;
                    continue;
                }
                let lits: Vec<Option<Lit>> = f
                    .bits
                    .iter()
                    .map(|b| {
                        let r = RegBitRef {
                            reg: base.checked_add(b.reg)?,
                            bit: b.bit,
                        };
                        let l = red.latch_lit(*gold.get(&r)?)?;
                        Some(if b.inverted { !l } else { l })
                    })
                    .collect();
                for c in &clauses {
                    if c.iter()
                        .any(|&(p, _)| lits.get(p).is_none_or(Option::is_none))
                    {
                        out.clauses_without_lits += 1;
                        continue;
                    }
                    let Some(cand) = instantiate(c, &lits) else {
                        continue;
                    };
                    if seen.insert(cand) {
                        out.candidates.push(cand);
                        out.origin.push(row);
                        out.facts[row].proposed += 1;
                    }
                }
            }
        }
    }
    out
}

/// Where a candidate was dropped: the loop (from 1, in the order the loops start), the round and
/// the cause.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Drop {
    /// The loop.
    pub loop_no: u32,
    /// The round of the step case; 0 for the base case.
    pub round: u32,
    /// The cause, as in `drops.tsv`.
    pub cause: &'static str,
}

impl Expanded {
    /// The number of candidates of each kind ([`FactKind::ALL`] order) among `cands`.
    #[must_use]
    pub fn kinds_of(&self, cands: &[Candidate]) -> [u64; 4] {
        let index: BTreeMap<Candidate, usize> = self
            .candidates
            .iter()
            .zip(&self.origin)
            .map(|(c, o)| (*c, *o))
            .collect();
        let mut n = [0u64; 4];
        for c in cands {
            if let Some(&o) = index.get(c) {
                let k = FactKind::ALL
                    .iter()
                    .position(|k| *k == self.facts[o].kind)
                    .unwrap_or(0);
                n[k] += 1;
            }
        }
        n
    }

    /// The table of the facts: kind, source (which names the module), instances, candidates
    /// proposed and candidates among `lemmas`, one row per fact in model order, tab separated,
    /// with a header line.
    #[must_use]
    pub fn table(&self, lemmas: &[Candidate], dropped: &BTreeMap<Candidate, Drop>) -> String {
        let kept: HashSet<&Candidate> = lemmas.iter().collect();
        let mut proved = vec![0u64; self.facts.len()];
        let mut alive = vec![0u64; self.facts.len()];
        let mut gone: Vec<Vec<String>> = vec![Vec::new(); self.facts.len()];
        for (c, &o) in self.candidates.iter().zip(&self.origin) {
            if kept.contains(c) {
                proved[o] += 1;
            } else if let Some(d) = dropped.get(c) {
                gone[o].push(format!("loop{}:round{}:{}", d.loop_no, d.round, d.cause));
            } else {
                alive[o] += 1;
            }
        }
        let mut s = String::from("kind\tsource\tinstances\tproposed\tlemmas\tfate\n");
        for (i, f) in self.facts.iter().enumerate() {
            // `alive` is a candidate that no loop dropped and that is no lemma: the run ended
            // (a budget) before it was decided.
            let mut fate = format!("kept={} alive={}", proved[i], alive[i]);
            if !gone[i].is_empty() {
                let _ = write!(fate, " dropped={}", gone[i].join(","));
            }
            let _ = writeln!(
                s,
                "{}\t{}\t{}\t{}\t{}\t{fate}",
                f.kind.name(),
                f.source,
                f.instances,
                f.proposed,
                proved[i]
            );
        }
        s
    }
}
