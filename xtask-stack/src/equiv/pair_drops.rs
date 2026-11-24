//! `cargo xtask equiv gold-size --pair-drops N`: why the register pairs leave the paired stage.
//!
//! Builds the miter of the netlist run (the reset `rst_ni` low for one step, the paired starts
//! of the register pairs by name), its search AIG and the candidates of the paired stage
//! (`sc_equiv_search::regpair::seeds`, the part before the simulation candidates), then runs
//! the houdini loop of the induction itself: assume every live item in frame 0, ask for a
//! state where some live item fails in frame 1, drop the items the model violates. For the
//! first `N` dropped pairs of a gold and an impl register bit it keeps the model and prints:
//!
//! - whether a simulation from reset (64 lanes, 64 steps, random inputs) also shows the pair
//!   false after the reset step (then the pair is false in a reachable state: a real
//!   difference, a naming or polarity mistake or a reset phase effect), and in which step first;
//! - the flip analysis of the model: each latch of the support of the two next states whose
//!   flip in frame 0 makes the pair hold in frame 1, by kind (a gold or impl bit with a live
//!   pair, with a dropped pair, without a pair, the reset marker).
//!
//! A measurement: nothing reads it. The SAT calls are one per round on one two-frame encoding.

#![allow(
    clippy::many_single_char_names,
    reason = "a, b, g, i, k, l, s, v are the latches, literals and states of the replay"
)]

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, anyhow};
use sc_equiv_rtl::model::aig::aig::Node;
use sc_equiv_rtl::model::aig::{Aig, Lit, Side};
use sc_equiv_rtl::model::ir::{Level, Model};
use sc_equiv_rtl::model::miter::{Miter, MiterSpec, StartPair, build};
use sc_equiv_rtl::model::rules::Rules;
use sc_equiv_rtl::model::seq::ClockSpec;
use sc_equiv_search::candidate::Candidate;
use sc_equiv_search::prune::{Reduced, zero_latches};
use sc_equiv_search::regpair::{register_pairs, seeds};
use sc_equiv_search::sat::Cnf;
use sc_equiv_search::signature::SimScope;
use sc_equiv_search::simulate::{SimModel, sample_from};
use sc_sat::{BatSolver, Budget, Lit as SLit, SatResult, SatSolver};

fn diags(ds: &[sc_api::diag::Diagnostic]) -> anyhow::Error {
    anyhow!(
        "{}",
        ds.iter()
            .take(8)
            .map(|d| format!("{}: {}", d.code().as_str(), d.message))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

/// The start pairs of rule "paired start", as the netlist run picks them.
fn start_pairs(m: &Miter) -> Vec<StartPair> {
    let pairs = register_pairs(&m.model, &m.names, &|id| Some(m.names.is_inverted(id)));
    let free: BTreeSet<u32> = m
        .model
        .latches()
        .iter()
        .filter(|l| l.init == sc_equiv_rtl::model::aig::Init::Free)
        .map(|l| l.var)
        .collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for c in pairs.candidates {
        let (g, i, inverted) = match c {
            Candidate::Equal(g, i) => (g, i, false),
            Candidate::Inverse(g, i) => (g, i, true),
            Candidate::Const(..)
            | Candidate::EqualWhen(..)
            | Candidate::Or2(..)
            | Candidate::Or3(..) => continue,
        };
        let (Some(&(Side::Gold, gold)), Some(&(Side::Impl, imp))) =
            (m.reg_bits.get(&g), m.reg_bits.get(&i))
        else {
            continue;
        };
        if free.contains(&g.var()) && free.contains(&i.var()) && seen.insert(gold) {
            out.push(StartPair {
                gold,
                imp,
                inverted,
            });
        }
    }
    out
}

/// A kept drop: the item, the frame-0 latch values and the frame-0 inputs.
type Drop0 = (usize, Vec<bool>, Vec<bool>);

/// One item of the loop: `first | guards | relation`, or `!bad`.
#[derive(Clone)]
struct Item {
    cand: Option<Candidate>,
    lits: Vec<Lit>,
    relation: Rel,
}

#[derive(Clone, Copy)]
enum Rel {
    Equal(Lit, Lit),
    Inverse(Lit, Lit),
    Const(Lit, bool),
}

/// The clause of an item in frame `f`.
fn clause(cnf: &mut Cnf<'_, BatSolver>, f: usize, it: &Item) -> SLit {
    let mut lits: Vec<SLit> = it.lits.iter().map(|l| cnf.lit(f, *l)).collect();
    // `Cnf::differ` is one-sided (d -> a != b); the relation needs both directions.
    let xor = |cnf: &mut Cnf<'_, BatSolver>, a: Lit, b: Lit| {
        let (sa, sb) = (cnf.lit(f, a), cnf.lit(f, b));
        let s = cnf.solver_mut();
        let d = SLit::pos(s.new_var());
        s.add_clause(&[!d, sa, sb]);
        s.add_clause(&[!d, !sa, !sb]);
        s.add_clause(&[d, !sa, sb]);
        s.add_clause(&[d, sa, !sb]);
        d
    };
    let rel = match it.relation {
        Rel::Equal(a, b) => !xor(cnf, a, b),
        Rel::Inverse(a, b) => xor(cnf, a, b),
        Rel::Const(a, c) => {
            let l = cnf.lit(f, a);
            if c { l } else { !l }
        }
    };
    lits.push(rel);
    let s = cnf.solver_mut();
    let o = SLit::pos(s.new_var());
    // o <-> OR(lits)
    let mut big = vec![!o];
    big.extend(lits.iter().copied());
    s.add_clause(&big);
    for l in &lits {
        s.add_clause(&[o, !*l]);
    }
    o
}

/// Concrete evaluation of the AIG on latch and input values.
fn eval(aig: &Aig, latch: &[bool], input: &[bool]) -> Vec<bool> {
    let mut val = vec![false; aig.num_vars() as usize + 1];
    for (k, l) in aig.latches().iter().enumerate() {
        val[l.var as usize] = latch[k];
    }
    for (k, (_, v)) in aig.inputs().enumerate() {
        val[v as usize] = input[k];
    }
    let lit = |val: &[bool], l: Lit| val[l.var() as usize] ^ l.is_negated();
    for (v, a, b) in aig.ands() {
        val[v as usize] = lit(&val, a) && lit(&val, b);
    }
    val
}

/// The latch index of each latch variable.
fn latch_index(aig: &Aig) -> BTreeMap<u32, usize> {
    aig.latches()
        .iter()
        .enumerate()
        .map(|(k, l)| (l.var, k))
        .collect()
}

/// The latches in the combinational cone of `roots`.
fn support(aig: &Aig, roots: &[Lit]) -> BTreeSet<u32> {
    let mut seen = BTreeSet::new();
    let mut out = BTreeSet::new();
    let mut stack: Vec<u32> = roots.iter().map(|l| l.var()).collect();
    while let Some(v) = stack.pop() {
        if !seen.insert(v) {
            continue;
        }
        match aig.node(v) {
            Some(Node::And(a, b)) => {
                stack.push(a.var());
                stack.push(b.var());
            }
            Some(Node::Latch(_)) => {
                out.insert(v);
            }
            _ => {}
        }
    }
    out
}

/// Runs the analysis and prints the table.
///
/// # Errors
///
/// When the miter does not build or a SAT call fails.
/// One dropped pair of a gold and an impl register bit.
pub struct DropRow {
    /// The gold latch, `Gold:<name>`.
    pub gold: String,
    /// The impl latch, `Impl:<name>`.
    pub imp: String,
    /// The first step after the reset step where simulation shows the pair false, and the most
    /// lanes of a step that did.
    pub sim_false: Option<(usize, u32)>,
    /// The latches in the support of the two next states.
    pub support: usize,
    /// The latches whose flip with their live partners makes the pair hold, `name=value`.
    pub joint: Vec<String>,
    /// The latches without a live partner whose flip alone makes the pair hold.
    pub alone: Vec<String>,
}

/// What [`analyse`] found.
pub struct Analysis {
    /// One line per round and a summary line.
    pub log: Vec<String>,
    /// The dropped pairs, in drop order.
    pub rows: Vec<DropRow>,
}

/// Runs the analysis and prints the table.
///
/// # Errors
///
/// As [`analyse`].
pub fn run(
    gold: &Model,
    imp: &Model,
    clock: &ClockSpec,
    rules: Rules,
    wanted: usize,
) -> Result<()> {
    let a = analyse(gold, imp, clock, rules, wanted)?;
    for l in &a.log {
        println!("{l}");
    }
    println!("pair\tsim-false\tsupport\tjoint flips\talone flips");
    for r in &a.rows {
        println!(
            "{} ~ {}\t{}\t{}\t{} [{}]\t{} [{}]",
            r.gold,
            r.imp,
            r.sim_false.map_or_else(
                || "never".to_owned(),
                |(s, l)| format!("step {s} ({l} lanes)")
            ),
            r.support,
            r.joint.len(),
            r.joint
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join(" "),
            r.alone.len(),
            r.alone
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    Ok(())
}

/// The houdini loop and the replay of the first `wanted` dropped register pairs.
///
/// # Errors
///
/// When the miter does not build or a SAT call fails.
#[allow(clippy::too_many_lines, reason = "a measurement: one pass per phase")]
pub fn analyse(
    gold: &Model,
    imp: &Model,
    clock: &ClockSpec,
    rules: Rules,
    wanted: usize,
) -> Result<Analysis> {
    let mut log = Vec::new();
    let mut rows = Vec::new();
    let mut spec = MiterSpec {
        clock: clock.clone(),
        resets: vec![("rst_ni".to_owned(), Level::Low)],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
    };
    let m0 = build(gold, imp, &spec, &rules).map_err(|d| diags(&d))?;
    spec.start_pairs = start_pairs(&m0);
    let m = build(gold, imp, &spec, &rules).map_err(|d| diags(&d))?;
    let first = m.first.unwrap_or(Lit::FALSE);
    let red = Reduced::with_zeros(&m.model, &m.rails, &m.names, first, &zero_latches(&m.model));
    let aig = &red.aig;
    let s = seeds(aig, &red.names, &red.rails, (64, 16, 7), SimScope::Cones);
    let mut items: Vec<Item> = s.candidates[..s.paired]
        .iter()
        .map(|c| {
            let l = c.lemma(&red.rails, red.first);
            let mut lits = vec![l.first];
            lits.extend(l.guards);
            Item {
                cand: Some(*c),
                lits,
                relation: match l.relation {
                    Candidate::Equal(a, b) => Rel::Equal(a, b),
                    Candidate::Inverse(a, b) => Rel::Inverse(a, b),
                    Candidate::Const(a, v) => Rel::Const(a, v),
                    Candidate::EqualWhen(..) | Candidate::Or2(..) | Candidate::Or3(..) => {
                        unreachable!("`lemma` lowers these to an `Equal` or a `Const`")
                    }
                },
            }
        })
        .collect();
    for (_, b) in aig.bads() {
        items.push(Item {
            cand: None,
            lits: vec![],
            relation: Rel::Const(*b, false),
        });
    }
    // The reset facts: `first -> latch == reset value`.
    for l in aig.latches() {
        let v = match l.init {
            sc_equiv_rtl::model::aig::Init::Zero => false,
            sc_equiv_rtl::model::aig::Init::One => true,
            sc_equiv_rtl::model::aig::Init::Free => continue,
        };
        items.push(Item {
            cand: None,
            lits: vec![!red.first],
            relation: Rel::Const(Lit::new(l.var, false), v),
        });
    }
    log.push(format!(
        "search AIG: {} gates, {} latches; paired-stage candidates {}, items {}",
        aig.num_ands(),
        aig.latches().len(),
        s.paired,
        items.len()
    ));
    let mut cnf = Cnf::new(aig, false, BatSolver::new());
    let job = sc_kernel::Job::default();
    let mut act0 = Vec::new();
    let mut c1 = Vec::new();
    for it in &items {
        let a = clause(&mut cnf, 0, it);
        act0.push(a);
        c1.push(clause(&mut cnf, 1, it));
    }
    let lidx = latch_index(aig);
    let inputs: Vec<u32> = aig.inputs().map(|(_, v)| v).collect();
    let mut live = vec![true; items.len()];
    // The item, the frame-0 latch values and the frame-0 inputs of each kept drop.
    let mut drops: Vec<Drop0> = Vec::new();
    let mut round = 0;
    while drops.len() < wanted {
        round += 1;
        // Some live item fails in frame 1.
        let sel = SLit::pos(cnf.solver_mut().new_var());
        let mut cl = vec![!sel];
        for (k, l) in c1.iter().enumerate() {
            if live[k] {
                cl.push(!*l);
            }
        }
        cnf.solver_mut().add_clause(&cl);
        let mut assume: Vec<SLit> = act0
            .iter()
            .enumerate()
            .filter(|(k, _)| live[*k])
            .map(|(_, a)| *a)
            .collect();
        assume.push(sel);
        let res = cnf
            .solver_mut()
            .solve(&assume, Budget { conflicts: None }, &job)
            .map_err(|d| anyhow!("{}", d.message))?;
        let SatResult::Sat(model) = res else {
            log.push(format!("round {round}: fixed point"));
            break;
        };
        // The model: frame-0 latches and inputs of frames 0 and 1.
        let s0: Vec<bool> = aig
            .latches()
            .iter()
            .map(|l| {
                let x = cnf.lit(0, Lit::new(l.var, false));
                model.lit_value(x)
            })
            .collect();
        let in0: Vec<bool> = inputs
            .iter()
            .map(|v| {
                let x = cnf.lit(0, Lit::new(*v, false));
                model.lit_value(x)
            })
            .collect();
        let mut dropped = 0;
        for (k, l) in c1.iter().enumerate() {
            if live[k] && !model.lit_value(*l) {
                live[k] = false;
                dropped += 1;
                let is_pair = matches!(
                    items[k].cand,
                    Some(Candidate::Equal(..) | Candidate::Inverse(..))
                );
                if is_pair && drops.len() < wanted {
                    drops.push((k, s0.clone(), in0.clone()));
                }
            }
        }
        log.push(format!("round {round}: dropped {dropped}"));
    }
    // Simulation from reset of the search AIG.
    let steps = 64usize;
    let model = SimModel::new(aig);
    let mut sim_vals: Vec<Vec<u64>> = Vec::new();
    sample_from(
        &model,
        1,
        u32::try_from(steps).unwrap_or(u32::MAX),
        11,
        0,
        |st| {
            sim_vals.push((0..=aig.num_vars()).map(|v| st.row(v)[0]).collect());
        },
    );
    let name = |v: u32| -> String {
        match aig.node(v) {
            Some(Node::Latch(id)) => red
                .names
                .get(id)
                .map_or_else(|| format!("latch {v}"), |(s, n)| format!("{s:?}:{n}")),
            _ => format!("var {v}"),
        }
    };
    // The relation of each live item over latch pairs: which latches have a live pair.
    let mut partner: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut paired_any: BTreeSet<u32> = BTreeSet::new();
    for (k, it) in items.iter().enumerate() {
        if let Some(Candidate::Equal(a, b) | Candidate::Inverse(a, b)) = it.cand {
            paired_any.insert(a.var());
            paired_any.insert(b.var());
            if live[k] {
                partner.entry(a.var()).or_default().push(b.var());
                partner.entry(b.var()).or_default().push(a.var());
            }
        }
    }
    for (k, s0, in0) in &drops {
        let it = &items[*k];
        let Some(Candidate::Equal(a, b) | Candidate::Inverse(a, b)) = it.cand else {
            continue;
        };
        // Simulation: the first step after the reset step where the guarded pair is false.
        let mut first_step = None;
        let mut lanes = 0u32;
        for (st, v) in sim_vals.iter().enumerate().skip(1) {
            let get = |l: Lit| {
                let w = v[l.var() as usize];
                if l.is_negated() { !w } else { w }
            };
            let excuse = it.lits.iter().fold(0u64, |acc, l| acc | get(*l));
            let rel = match it.relation {
                Rel::Equal(x, y) => !(get(x) ^ get(y)),
                Rel::Inverse(x, y) => get(x) ^ get(y),
                Rel::Const(x, c) => {
                    if c {
                        get(x)
                    } else {
                        !get(x)
                    }
                }
            };
            let bad = !(excuse | rel);
            if bad != 0 {
                lanes = lanes.max(bad.count_ones());
                first_step.get_or_insert(st);
            }
        }
        // Flip analysis on the model.
        let lat = |v: u32| lidx.get(&v).copied();
        let (Some(ka), Some(kb)) = (lat(a.var()), lat(b.var())) else {
            continue;
        };
        let next_a = aig.latches()[ka].next;
        let next_b = aig.latches()[kb].next;
        let mut roots = vec![next_a, next_b];
        roots.extend(it.lits.iter().copied());
        let sup = support(aig, &roots);
        let check = |s: &[bool]| {
            let v = eval(aig, s, in0);
            let lit = |l: Lit| v[l.var() as usize] ^ l.is_negated();
            let (na, nb) = (lit(next_a), lit(next_b));
            match it.relation {
                Rel::Equal(..) => na == nb,
                Rel::Inverse(..) => na != nb,
                Rel::Const(..) => true,
            }
        };
        if check(s0) {
            // The frame-1 relation is decided by more than the two next states (a guard).
            continue;
        }
        // Flip a latch together with its live partners (a state that keeps every live pair),
        // or alone when it has none; keep the flips that make the pair hold in frame 1.
        let mut joint: Vec<String> = Vec::new();
        let mut alone: Vec<String> = Vec::new();
        let mut done: BTreeSet<u32> = BTreeSet::new();
        for &l in &sup {
            if l == red.first.var() || done.contains(&l) {
                continue;
            }
            let group: Vec<u32> = std::iter::once(l)
                .chain(partner.get(&l).into_iter().flatten().copied())
                .collect();
            let mut st = s0.clone();
            for g in &group {
                done.insert(*g);
                if let Some(k) = lat(*g) {
                    st[k] = !st[k];
                }
            }
            if !check(&st) {
                continue;
            }
            if group.len() > 1 {
                joint.push(format!(
                    "{}={}",
                    name(l),
                    u8::from(lat(l).is_some_and(|k| s0[k]))
                ));
            } else {
                let tag = if paired_any.contains(&l) {
                    "dropped"
                } else {
                    "unpaired"
                };
                alone.push(format!("{}[{tag}]", name(l)));
            }
        }
        rows.push(DropRow {
            gold: name(a.var()),
            imp: name(b.var()),
            sim_false: first_step.map(|s| (s, lanes)),
            support: sup.len(),
            joint,
            alone,
        });
    }
    Ok(Analysis { log, rows })
}

#[cfg(test)]
mod tests {
    use sc_equiv_rtl::model::ir::{
        Dir, Edge, Model, Module, ModuleId, Node, Op, Port, Reg, RegName, Sig, SigId,
    };
    use sc_equiv_rtl::model::rules::Rules;
    use sc_equiv_rtl::model::seq::ClockSpec;

    use super::analyse;

    /// `r <= d` (or `r <= !d` with `invert`), `s <= r`, `y = s`; inputs `clk_i`, `rst_ni`,
    /// `d`. The pair of `s` is inductive only with the pair of `r` assumed.
    fn model(invert: bool) -> Model {
        let sig = |w: u32| Sig {
            width: w,
            name: None,
        };
        let port = |n: &str, dir: Dir, s: u32| Port {
            name: n.parse().unwrap_or_else(|e| panic!("{e:?}")),
            dir,
            sig: SigId(s),
        };
        let reg = |n: &str, d: u32, q: u32| Reg {
            name: RegName(vec![n.parse().unwrap_or_else(|e| panic!("{e:?}"))]),
            clk: SigId(0),
            edge: Edge::Pos,
            d: SigId(d),
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q: SigId(q),
        };
        let mut nodes = Vec::new();
        let d = if invert {
            nodes.push(Node {
                op: Op::Not,
                args: vec![SigId(2)],
                out: SigId(4),
            });
            4
        } else {
            2
        };
        let m = Module {
            name: "top".to_owned(),
            ports: vec![
                port("clk_i", Dir::In, 0),
                port("rst_ni", Dir::In, 1),
                port("d", Dir::In, 2),
                port("y", Dir::Out, 3),
            ],
            sigs: vec![sig(1), sig(1), sig(1), sig(1), sig(1), sig(1)],
            nodes,
            regs: vec![reg("r", d, 5), reg("s", 5, 3)],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        };
        Model {
            modules: vec![m],
            top: ModuleId(0),
            side_conditions: Vec::new(),
            wires: std::collections::BTreeMap::new(),
        }
    }

    fn clock() -> ClockSpec {
        ClockSpec::One {
            port: "clk_i".to_owned(),
            edge: Edge::Pos,
        }
    }

    #[test]
    fn equal_registers_are_not_dropped() {
        let a = analyse(&model(false), &model(false), &clock(), Rules::exact(), 4)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(a.rows.is_empty());
        assert_eq!(
            a.log.last().map(String::as_str),
            Some("round 1: fixed point")
        );
    }

    #[test]
    fn a_real_difference_is_dropped_and_false_in_simulation() {
        let a = analyse(&model(false), &model(true), &clock(), Rules::exact(), 4)
            .unwrap_or_else(|e| panic!("{e}"));
        let r = a
            .rows
            .first()
            .unwrap_or_else(|| panic!("no drop: {:?}", a.log));
        assert_eq!((r.gold.as_str(), r.imp.as_str()), ("Gold:r", "Impl:r"));
        let (step, lanes) = r.sim_false.unwrap_or_else(|| panic!("never false"));
        assert!(step >= 1 && lanes > 0, "{step} {lanes}");
        // The next states read only the input, so no latch flip makes the pair hold.
        assert!(r.joint.is_empty() && r.alone.is_empty());
    }
}
