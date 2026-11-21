//! The self-check of the clock gate pass: the result is the input with the recorded edits, each
//! edit keeps the behaviour of its register, and each relation the edits rest on is proved
//! again.
//!
//! The checks, in order (each failure is `SYN1211` and the runner restores the input):
//!
//! 1. An empty record leaves the Bit IR as it was.
//! 2. Each recorded take is a latch in clock-gate form in the input.
//! 3. The record applied to a clone of the input (`apply_record`, the same calls as the pass)
//!    is the result, compared by `content_eq` over every element and node, so the checks below
//!    judge the whole result and not only the moved flops.
//! 4. Each moved flop: the gate has no test enable, the gate clock is the old clock of the flop
//!    and the enable along the new clock, with the enable the flop keeps, is the old enable
//!    for the reason the record gives.
//! 5. Each relation is proved again from the Bit IR alone. A refutation fails the check; an
//!    open answer is a warning (`SYN1212`) and a count, and keeps the result: the pass applies
//!    only relations it proved itself, and this is a second check.
//!
//! Cost and parallel work: the clone and `content_eq` of check 3 are a pass over the design, as
//! the comparison of every other refinement; check 4 runs in chunks of `CHUNK` records in
//! parallel (results are the first failure of each chunk, taken in chunk order); check 5 runs one
//! query per relation in parallel, started by falling cone size. The serial parts are check 2
//! (one step per RTL gate taken, edit-sized) and the merge of the verdicts (one step per
//! relation). Memory: the clone of the input, plus threads times the largest pair cone for the
//! queries (`prove`), plus one verdict per relation. The output is the same at any thread
//! count: the first failure in record order is reported and the verdicts are merged in
//! relation order.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeKind, SeqId, SeqInfo};
use sc_check::CheckOpts;
use sc_kernel::{Env, try_map, try_map_costed};

use super::prove::{Verdict, cone_cost, prove};
use super::record::{GateOp, GateRecord, RelKind, Relation, SharedRecord, Why, apply_record};
use crate::codes::{SYN1211, SYN1212};
use crate::map::gates::{TakenGate, apply_takes};
use crate::runner::{Mismatch, Refinement};
use crate::sweep::BitSubject;

/// The move records of one chunk of the parallel check 4.
const CHUNK: usize = 4096;

/// What the re-proof left open in one module.
#[derive(Clone, Debug)]
struct Open {
    name: String,
    count: u32,
    first: String,
}

/// The self-check of the clock gate pass.
#[derive(Debug)]
pub struct ClockGateRefinement {
    record: SharedRecord,
    reproof: CheckOpts,
    open: Mutex<Vec<Open>>,
}

impl ClockGateRefinement {
    /// A check of the result against `record`, with the options of the re-proof.
    #[must_use]
    pub fn new(record: SharedRecord, reproof: CheckOpts) -> ClockGateRefinement {
        ClockGateRefinement {
            record,
            reproof,
            open: Mutex::new(Vec::new()),
        }
    }

    /// `SYN1212` per module with relations the re-proof of the last check left open, in module
    /// order (empty when none).
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        let c = self
            .reproof
            .budget
            .conflicts
            .map_or_else(|| "an unlimited number of".to_owned(), |c| c.to_string());
        self.open_rows()
            .iter()
            .map(|o| {
                Diagnostic::new(
                    SYN1212,
                    format!(
                        "module {}: {} relations the pass applied were not proved again within {c} conflicts ({})",
                        o.name, o.count, o.first
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": o.name,
                    "relations": o.count,
                    "first": o.first,
                }))
            })
            .collect()
    }

    /// The relations the re-proof of the last check left open.
    #[must_use]
    pub fn undecided(&self) -> u32 {
        self.open_rows().iter().map(|o| o.count).sum()
    }

    fn open_rows(&self) -> Vec<Open> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

fn fail(reason: &str) -> Diagnostic {
    Diagnostic::new(SYN1211, format!("pass clock_gate: {reason}"))
        .with_payload(serde_json::json!({"reason": reason}))
}

fn reg_name(ir: &BitIr, seq: SeqId) -> String {
    ir.str(ir.seq_name(seq)).to_owned()
}

/// A literal as text: the name of the element it reads, else its node.
fn lit_text(ir: &BitIr, l: Lit) -> String {
    let base = match ir.seq_of(l.node()) {
        Some(s) => reg_name(ir, s),
        None => l.node().to_string(),
    };
    if l.is_compl() {
        format!("!{base}")
    } else {
        base
    }
}

fn relation_text(ir: &BitIr, r: &Relation) -> String {
    let op = match r.kind {
        RelKind::Equal => "==",
        RelKind::Implies => "->",
    };
    format!("{} {op} {}", lit_text(ir, r.a), lit_text(ir, r.b))
}

/// Whether `l` is `!and(!x, !y)`, the OR of `x` and `y`.
fn is_or_of(ir: &BitIr, lit: Lit, x: Lit, y: Lit) -> bool {
    if !lit.is_compl() || ir.node_kind(lit.node()) != NodeKind::And {
        return false;
    }
    let [first, second] = ir.fanins(lit.node());
    (first == x.not() && second == y.not()) || (first == y.not() && second == x.not())
}

/// Whether the control `r` is `and(x, en)`: a reset that only acts under the enable. Written
/// again here, not shared with the pass.
fn under_enable(ir: &BitIr, r: Lit, en: Lit) -> bool {
    !r.is_compl() && ir.node_kind(r.node()) == NodeKind::And && ir.fanins(r.node()).contains(&en)
}

/// Whether `t` is a latch that gates a clock, in the form `c & latch(!c, d)`.
fn in_gate_form(ir: &BitIr, t: &TakenGate) -> bool {
    if ir.node_kind(t.latch) != NodeKind::Latch
        || ir.node_kind(t.and) != NodeKind::And
        || ir.node_module(t.latch) != Some(t.m)
    {
        return false;
    }
    let Some(seq) = ir.seq_of(t.latch) else {
        return false;
    };
    let info = ir.seq_info(seq);
    if info.en != Some(t.clk.not()) {
        return false;
    }
    let q = Lit::new(t.latch, false);
    let [p, r] = ir.fanins(t.and);
    if !((p == t.clk && r == q) || (p == q && r == t.clk)) {
        return false;
    }
    if t.te == Lit::FALSE {
        info.data == t.en
    } else {
        is_or_of(ir, info.data, t.en, t.te)
    }
}

/// The relation `i` of the record in module `m`, when it has the kind.
fn relation(rec: &GateRecord, i: u32, m: BModuleId) -> Option<&Relation> {
    rec.relations.get(i as usize).filter(|r| r.m == m)
}

/// Check 4 for the move `seq` behind the gate of `after`: the reason it fails, or none.
/// `mid` is the input with the takes applied.
fn move_failure(
    rec: &GateRecord,
    mid: &BitIr,
    after: &BitIr,
    seq: SeqId,
    why: Why,
) -> Option<String> {
    let name = reg_name(mid, seq);
    let old: SeqInfo = mid.seq_info(seq);
    let new: SeqInfo = after.seq_info(seq);
    let gate = new
        .clk
        .filter(|c| !c.is_compl())
        .and_then(|c| after.seq_of(c.node()))
        .map(|s| after.seq_info(s))
        .filter(|g| g.kind == NodeKind::ClockGate);
    let Some(gate) = gate else {
        return Some(format!(
            "register {name}: the gate clock is not its old clock"
        ));
    };
    if gate.data != Lit::FALSE {
        return Some(format!("register {name}: the gate has a test enable"));
    }
    if gate.clk != old.clk {
        return Some(format!(
            "register {name}: the gate clock is not its old clock"
        ));
    }
    let wrong = || format!("register {name}: the enable along its new clock is not its old enable");
    let (Some(en0), Some(gate_en), Some((m, _))) = (old.en, gate.en, mid.seq_live(seq)) else {
        return Some(wrong());
    };
    // The enable the gate has to pass, and the enable the flop keeps.
    let (target, own) = match why {
        Why::Literal => (en0, None),
        Why::Equal(i) => match relation(rec, i, m) {
            Some(r) if r.kind == RelKind::Equal && r.a == en0 => (r.b, None),
            Some(r) if r.kind == RelKind::Equal && r.b == en0 => (r.a, None),
            _ => return Some(wrong()),
        },
        Why::Implied(i) => match relation(rec, i, m) {
            Some(r) if r.kind == RelKind::Implies && r.a == en0 => (r.b, Some(en0)),
            _ => return Some(wrong()),
        },
    };
    // A synchronous control wins over the enable, so the gate also passes it unless it acts
    // under the enable only.
    let passes = match old.sync_ctrl {
        Some((r, _)) => {
            is_or_of(mid, gate_en, target, r) || (gate_en == target && under_enable(mid, r, en0))
        }
        None => gate_en == target,
    };
    (!passes || new.en != own).then(wrong)
}

impl Refinement<BitSubject> for ClockGateRefinement {
    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let rec = self
            .record
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        // 1. An empty record changes nothing.
        if rec.takes.is_empty() && rec.ops.is_empty() {
            return if before.ir.content_eq(&after.ir) {
                Ok(Vec::new())
            } else {
                Err(fail(
                    "the pass recorded nothing and still changed the Bit IR",
                ))
            };
        }
        // 2. The takes are latches in clock-gate form in the input.
        for t in &rec.takes {
            if !in_gate_form(&before.ir, t) {
                return Err(fail(&format!(
                    "take {}: the latch is not in clock-gate form in the input",
                    t.name
                )));
            }
        }
        // 3. The record applied to the input is the result, element by element and node by node.
        let mut expect = before.ir.clone();
        apply_record(&mut expect, &rec)?;
        if !expect.content_eq(&after.ir) {
            return Err(fail("the result is not the input with the recorded edits"));
        }
        drop(expect);
        // 4. Each move keeps its register.
        let mid: Cow<'_, BitIr> = if rec.takes.is_empty() {
            Cow::Borrowed(&before.ir)
        } else {
            let mut x = before.ir.clone();
            apply_takes(&mut x, &rec.takes)?;
            Cow::Owned(x)
        };
        let moves: Vec<(SeqId, Why)> = rec
            .ops
            .iter()
            .filter_map(|op| match op {
                GateOp::Move { seq, why, .. } => Some((*seq, *why)),
                _ => None,
            })
            .collect();
        let starts: Vec<usize> = (0..moves.len()).step_by(CHUNK).collect();
        let found = try_map(&starts, |_, &lo| {
            let hi = (lo + CHUNK).min(moves.len());
            Ok(moves[lo..hi]
                .iter()
                .find_map(|&(seq, why)| move_failure(&rec, &mid, &after.ir, seq, why)))
        })?;
        if let Some(reason) = found.into_iter().flatten().next() {
            return Err(fail(&reason));
        }
        // 5. Each relation is proved again.
        let job = &env.job;
        let verdicts = try_map_costed(
            &rec.relations,
            |r| cone_cost(&after.ir, r),
            |_, r| {
                let child = job.child(None);
                prove(&after.ir, r, &self.reproof, &child).map(|(v, _)| v)
            },
        )?;
        let mut open: BTreeMap<u32, Open> = BTreeMap::new();
        for (r, v) in rec.relations.iter().zip(verdicts) {
            match v {
                Verdict::Holds => {}
                Verdict::Refuted(why) => {
                    return Err(fail(&format!(
                        "relation {} in module {} does not hold: {why}",
                        relation_text(&after.ir, r),
                        after.ir.module_name(r.m)
                    )));
                }
                Verdict::Undecided => {
                    open.entry(r.m.raw())
                        .and_modify(|o| o.count += 1)
                        .or_insert_with(|| Open {
                            name: after.ir.module_name(r.m).to_owned(),
                            count: 1,
                            first: relation_text(&after.ir, r),
                        });
                }
            }
        }
        *self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = open.into_values().collect();
        Ok(Vec::new())
    }
}
