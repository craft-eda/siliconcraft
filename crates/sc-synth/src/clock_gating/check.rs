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
//!    Each rewritten flop (a `Data` op bit) is a moved flop behind the gate of its found enable
//!    (the relation of its `Hold` move has the enable of the rewrite), its new data is the one
//!    of the record, and a bit with no proved relation keeps its data.
//! 5. Each relation is proved again from the Bit IR alone. A refutation fails the check; an
//!    open answer is a warning (`SYN1212`) and a count, and keeps the result: the pass applies
//!    only relations it proved itself, and this is a second check.
//!
//! Only the Bit IR is compared (`BitSubject::regions`, `tops` and `kept` are not): the pass does
//! not touch them.
//!
//! Cost and parallel work: the clone and `content_eq` of check 3 are a pass over the design, as
//! the comparison of every other refinement (the clone is dropped before check 4 builds the
//! input with the takes applied, when there are takes, so the peak is one clone); check 4 runs in chunks of `CHUNK` records in
//! parallel (results are the first failure of each chunk, taken in chunk order); check 5 sizes the
//! cones in parallel and then runs one query per relation in parallel, started by falling cone
//! size. The serial parts are check 2
//! (one step per RTL gate taken, edit-sized) and the merge of the verdicts (one step per
//! relation). Memory: the clone of the input, plus threads times the largest pair cone for the
//! queries (`prove`), plus one verdict per relation. The output is the same at any thread
//! count: the first failure in record order is reported and the verdicts are merged in
//! relation order.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeKind, SeqId, SeqInfo};
use craft_kernel::{Env, try_map, try_map_costed};
use sc_check::CheckOpts;

use super::prove::{Verdict, cone_cost, prove};
use super::record::{GateOp, GateRecord, RelKind, Relation, Why, apply_record};
use crate::codes::{SYN1211, SYN1212, SYN1223, SYN1226};
use crate::dce::BitSubject;
use crate::map::gates::{TakenGate, apply_takes};
use craft_pass::{Check, Mismatch};

/// The move records of one chunk of the parallel check 4.
const CHUNK: usize = 4096;

/// The kind of the relations that a re-proof left open.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum OpenKind {
    /// Equalities and implications of the sharing.
    Share,
    /// Holds of the hold search.
    Hold,
    /// Data rewrites of the hold search.
    Rewrite,
}

impl OpenKind {
    fn of(k: RelKind) -> OpenKind {
        match k {
            RelKind::Hold { .. } => OpenKind::Hold,
            RelKind::Rewrite { .. } => OpenKind::Rewrite,
            _ => OpenKind::Share,
        }
    }

    fn code(self) -> craft_api::diag::Code {
        match self {
            OpenKind::Share => SYN1212,
            OpenKind::Hold => SYN1223,
            OpenKind::Rewrite => SYN1226,
        }
    }

    fn what(self) -> &'static str {
        match self {
            OpenKind::Share => "relations",
            OpenKind::Hold => "hold relations",
            OpenKind::Rewrite => "data rewrite relations",
        }
    }
}

/// What the re-proof left open in one module.
#[derive(Clone, Debug)]
struct Open {
    /// Whether the relations are holds of the hold search (`SYN1223`), else `SYN1212`.
    kind: OpenKind,
    name: String,
    count: u32,
    first: String,
}

/// The self-check of the clock gate pass.
#[derive(Debug)]
pub struct ClockGateRefinement {
    reproof: CheckOpts,
    open: Mutex<Vec<Open>>,
}

impl ClockGateRefinement {
    /// A check of the result of a run against its record, with the options of the re-proof.
    #[must_use]
    pub fn new(reproof: CheckOpts) -> ClockGateRefinement {
        // The text of `SYN1212` names the conflicts of one query, so there is no escalation.
        let reproof = CheckOpts {
            escalation: 0,
            ..reproof
        };
        ClockGateRefinement {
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
                    o.kind.code(),
                    format!(
                        "module {}: {} {} the pass applied were not proved again within {c} conflicts ({})",
                        o.name,
                        o.count,
                        o.kind.what(),
                        o.first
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
        RelKind::Hold { q, r: ctrl } => {
            return format!(
                "(!{} & !{}) -> {} == {}",
                lit_text(ir, r.a),
                lit_text(ir, ctrl),
                lit_text(ir, r.b),
                lit_text(ir, q)
            );
        }
        RelKind::Rewrite { r: ctrl, d2 } => {
            return format!(
                "({} & !{}) -> {} == {}",
                lit_text(ir, r.a),
                lit_text(ir, ctrl),
                lit_text(ir, d2),
                lit_text(ir, r.b)
            );
        }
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
    if info.en != Some(t.clk.not())
        || info.async_ctrl.is_some()
        || info.sync_ctrl.is_some()
        || ir.node_module(t.and) != Some(t.m)
    {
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

/// The record entry `i` in module `m` (a relation of another module is none).
fn relation(rec: &GateRecord, i: u32, m: BModuleId) -> Option<&Relation> {
    rec.relations.get(i as usize).filter(|r| r.m == m)
}

/// What check 4 found for one move: the reason it fails, or the relation it uses.
type MoveResult = Result<Vec<u32>, String>;

/// Check 4 for the move `seq` behind the gate of `after`. `mid` is the input with the takes
/// applied; the OR node of a gate enable is made by the pass, so it is read in `after` (its
/// fanins are literals of `mid`, which keep their IDs there).
///
/// The "gate has a test enable" reason and the "gate clock" reason for a clock that is no gate
/// are defence in depth: check 3 makes the result the replay of the record, and the replay
/// always moves a flop behind a new gate made with `te = 0`, so no recorded edit reaches them.
fn move_failure(rec: &GateRecord, mid: &BitIr, after: &BitIr, seq: SeqId, why: Why) -> MoveResult {
    let name = || reg_name(mid, seq);
    let old: SeqInfo = mid.seq_info(seq);
    let new: SeqInfo = after.seq_info(seq);
    let gate = new
        .clk
        .filter(|c| !c.is_compl())
        .and_then(|c| after.seq_of(c.node()))
        .map(|s| after.seq_info(s))
        .filter(|g| g.kind == NodeKind::ClockGate);
    let Some(gate) = gate else {
        return Err(format!(
            "register {}: the gate clock is not its old clock",
            name()
        ));
    };
    if gate.data != Lit::FALSE {
        return Err(format!("register {}: the gate has a test enable", name()));
    }
    if gate.clk != old.clk {
        return Err(format!(
            "register {}: the gate clock is not its old clock",
            name()
        ));
    }
    let wrong = || {
        format!(
            "register {}: the enable along its new clock is not its old enable",
            name()
        )
    };
    let (Some(gate_en), Some((m, _))) = (gate.en, mid.seq_live(seq)) else {
        return Err(wrong());
    };
    // The enable the flop had, the enable the gate has to pass, the enable the flop keeps and
    // the relations used. A flop with a found enable had none: its enable is the one of the
    // hold relation.
    let (en0, target, own, used) = if let Why::Hold { hold, equal } = why {
        let node = Lit::new(old.node, false);
        let ctrl = old.sync_ctrl.map_or(Lit::FALSE, |(r, _)| r);
        let found = match relation(rec, hold, m) {
            Some(r)
                if r.kind == RelKind::Hold { q: node, r: ctrl }
                    && r.b == old.data
                    && matches!(old.en, None | Some(Lit::TRUE)) =>
            {
                r.a
            }
            _ => return Err(wrong()),
        };
        let target = match equal {
            None => found,
            Some(i) => match relation(rec, i, m) {
                Some(r) if r.kind == RelKind::Equal && r.a == found => r.b,
                Some(r) if r.kind == RelKind::Equal && r.b == found => r.a,
                _ => return Err(wrong()),
            },
        };
        (
            found,
            target,
            None,
            vec![hold].into_iter().chain(equal).collect(),
        )
    } else {
        let Some(en0) = old.en else {
            return Err(wrong());
        };
        let (target, own, used) = match why {
            Why::Literal => (en0, None, None),
            Why::Equal(i) => match relation(rec, i, m) {
                Some(r) if r.kind == RelKind::Equal && r.a == en0 => (r.b, None, Some(i)),
                Some(r) if r.kind == RelKind::Equal && r.b == en0 => (r.a, None, Some(i)),
                _ => return Err(wrong()),
            },
            Why::Implied(i) => match relation(rec, i, m) {
                Some(r) if r.kind == RelKind::Implies && r.a == en0 => (r.b, Some(en0), Some(i)),
                _ => return Err(wrong()),
            },
            Why::Hold { .. } => return Err(wrong()),
        };
        (en0, target, own, used.into_iter().collect())
    };
    // A synchronous control wins over the enable, so the gate also passes it unless it acts
    // under the enable only.
    let passes = match old.sync_ctrl {
        Some((r, _)) => {
            is_or_of(after, gate_en, target, r) || (gate_en == target && under_enable(mid, r, en0))
        }
        None => gate_en == target,
    };
    if !passes || new.en != own {
        return Err(wrong());
    }
    Ok(used)
}

/// Check 4 for the data rewrites: each bit of a `Data` op is moved with a `Hold` whose found
/// enable is the enable of the rewrite, a bit with a relation has the new data and the relation
/// `(g & !r) -> d2 == d` of its flop, and a bit with none keeps its data. A relation is marked
/// as used (the register and gate are those of the bit's move).
fn data_failure(
    rec: &GateRecord,
    mid: &BitIr,
    after: &BitIr,
    uses: &mut BTreeMap<u32, (SeqId, u32)>,
) -> Result<(), String> {
    // The hold relation of each moved flop and its gate, by element.
    let moved_by: BTreeMap<SeqId, (u32, u32)> = rec
        .ops
        .iter()
        .filter_map(|op| match op {
            GateOp::Move {
                seq,
                gate,
                why: Why::Hold { hold, .. },
                ..
            } => Some((*seq, (*hold, *gate))),
            _ => None,
        })
        .collect();
    for op in &rec.ops {
        let GateOp::Data { m, c, bits } = op else {
            continue;
        };
        for b in bits {
            let name = reg_name(mid, b.seq);
            let old = mid.seq_info(b.seq);
            let new = after.seq_info(b.seq);
            let wrong = |what: &str| format!("register {name}: the data rewrite {what}");
            let Some(&(hold, gate)) = moved_by.get(&b.seq) else {
                return Err(wrong(
                    "is of a flop that is not moved behind a gate by a hold",
                ));
            };
            if relation(rec, hold, *m).is_none_or(|h| h.a != c.not()) {
                return Err(wrong("is not under the found enable of the move"));
            }
            let Some(i) = b.rel else {
                if new.data != old.data {
                    return Err(wrong("changed the data without a proved relation"));
                }
                continue;
            };
            let ctrl = old.sync_ctrl.map_or(Lit::FALSE, |(r, _)| r);
            let ok = relation(rec, i, *m).is_some_and(|r| {
                r.kind == RelKind::Rewrite { r: ctrl, d2: b.d2 }
                    && r.a == c.not()
                    && r.b == old.data
            });
            if !ok || new.data != b.d2 {
                return Err(wrong("does not rest on its relation"));
            }
            uses.entry(i).or_insert((b.seq, gate));
        }
    }
    Ok(())
}

/// Whether the literal is a node of module `m` (or the constant).
fn lit_in(ir: &BitIr, l: Lit, m: BModuleId) -> bool {
    l.node().raw() == 0 || (l.node().raw() < ir.node_count() && ir.node_module(l.node()) == Some(m))
}

/// What check 4 found in one chunk of moves: the first failure, and the first register and
/// gate (index among the gates of the record) that uses each relation.
#[derive(Default)]
struct Chunk {
    failure: Option<String>,
    uses: BTreeMap<u32, (SeqId, u32)>,
}

impl Check<BitSubject> for ClockGateRefinement {
    type Evidence = Arc<GateRecord>;

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        evidence: &Arc<GateRecord>,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let rec: &GateRecord = evidence;
        let _phase = env.live.phase("self_check");
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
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
        if let Err(e) = apply_record(&mut expect, rec) {
            return Err(fail(&format!(
                "the record cannot be applied to the input: {}",
                e.message
            )));
        }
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
        let gate_names: Vec<&str> = rec
            .ops
            .iter()
            .filter_map(|op| match op {
                GateOp::Gate { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        let moves: Vec<(SeqId, u32, Why)> = rec
            .ops
            .iter()
            .filter_map(|op| match op {
                GateOp::Move { seq, gate, why, .. } => Some((*seq, *gate, *why)),
                _ => None,
            })
            .collect();
        let starts: Vec<usize> = (0..moves.len()).step_by(CHUNK).collect();
        let found = try_map(&starts, |_, &lo| {
            let hi = (lo + CHUNK).min(moves.len());
            let mut chunk = Chunk::default();
            for &(seq, gate, why) in &moves[lo..hi] {
                match move_failure(rec, &mid, &after.ir, seq, why) {
                    Err(reason) => {
                        chunk.failure = Some(reason);
                        break;
                    }
                    Ok(used) => {
                        for i in used {
                            chunk.uses.entry(i).or_insert((seq, gate));
                        }
                    }
                }
            }
            Ok(chunk)
        })?;
        let mut uses: BTreeMap<u32, (SeqId, u32)> = BTreeMap::new();
        for chunk in found {
            if let Some(reason) = chunk.failure {
                return Err(fail(&reason));
            }
            for (i, u) in chunk.uses {
                uses.entry(i).or_insert(u);
            }
        }
        if let Err(reason) = data_failure(rec, &mid, &after.ir, &mut uses) {
            return Err(fail(&reason));
        }
        self.reprove(&after.ir, rec, (&uses, &gate_names), &env.job)?;
        Ok(Vec::new())
    }
}

impl ClockGateRefinement {
    /// Check 5: each relation is proved again. `uses` and `gate_names` name the register and
    /// gate that use a relation (from check 4).
    fn reprove(
        &self,
        after: &BitIr,
        rec: &GateRecord,
        (uses, gate_names): (&BTreeMap<u32, (SeqId, u32)>, &[&str]),
        job: &craft_kernel::Job,
    ) -> Result<(), Diagnostic> {
        // 5. Each relation is proved again. Its literals are checked first: a literal outside
        // its module would not be a cone.
        for r in &rec.relations {
            let extra = match r.kind {
                RelKind::Hold { q, r: ctrl } => lit_in(after, q, r.m) && lit_in(after, ctrl, r.m),
                RelKind::Rewrite { r: ctrl, d2 } => {
                    lit_in(after, d2, r.m) && lit_in(after, ctrl, r.m)
                }
                _ => true,
            };
            if !lit_in(after, r.a, r.m) || !lit_in(after, r.b, r.m) || !extra {
                return Err(fail(&format!(
                    "a recorded relation names a literal that is not in module {}",
                    after.module_name(r.m)
                )));
            }
        }
        let text = |i: usize, r: &Relation| {
            let base = relation_text(after, r);
            match u32::try_from(i).ok().and_then(|i| uses.get(&i)) {
                Some(&(seq, gate)) => format!(
                    "{base}, used by register {} behind {}",
                    reg_name(after, seq),
                    gate_names.get(gate as usize).copied().unwrap_or("?")
                ),
                None => base,
            }
        };
        // The costs first, in parallel: `try_map_costed` calls its cost function serially.
        let costs = try_map(&rec.relations, |_, r| Ok(cone_cost(after, r)))?;
        let order: Vec<usize> = (0..rec.relations.len()).collect();
        let verdicts = try_map_costed(
            &order,
            |&i| costs[i],
            |_, &i| {
                let r = &rec.relations[i];
                let child = job.child(None);
                match prove(after, r, &self.reproof, &child) {
                    Ok((v, _)) => Ok(v),
                    // The verifier refuses a loop through logic, so a cone with a loop cannot
                    // be built from a verified Bit IR; this keeps the code of the check.
                    Err(e) if e.code().as_str() == "SYN0912" => Ok(Verdict::Loop),
                    Err(e) => Err(e),
                }
            },
        )?;
        let mut open: BTreeMap<(u32, OpenKind), Open> = BTreeMap::new();
        for (i, (r, v)) in rec.relations.iter().zip(verdicts).enumerate() {
            match v {
                Verdict::Holds => {}
                Verdict::Loop => {
                    return Err(fail(&format!(
                        "relation {} in module {}: its cone has a loop",
                        text(i, r),
                        after.module_name(r.m)
                    )));
                }
                Verdict::Refuted { why, .. } => {
                    return Err(fail(&format!(
                        "relation {} in module {} does not hold: {why}",
                        text(i, r),
                        after.module_name(r.m)
                    )));
                }
                Verdict::Undecided => {
                    let kind = OpenKind::of(r.kind);
                    open.entry((r.m.raw(), kind))
                        .and_modify(|o| o.count += 1)
                        .or_insert_with(|| Open {
                            kind,
                            name: after.module_name(r.m).to_owned(),
                            count: 1,
                            first: text(i, r),
                        });
                }
            }
        }
        *self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = open.into_values().collect();
        Ok(())
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    clippy::unwrap_used,
    reason = "tests; literals read best as e, f, r, s"
)]
mod tests {
    use std::sync::Arc;

    use craft_bit::{DffSpec, SetReset};

    use super::super::record::GateEn;
    use super::*;

    struct Fx {
        ir: BitIr,
        m: BModuleId,
        clk: Lit,
        e: Lit,
        f: Lit,
        r: Lit,
        s: Lit,
    }

    fn fx() -> Fx {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let mut input = |n: &str| ir.add_input(m, n, 0).unwrap();
        let (clk, e, f, r, s) = (input("clk"), input("e"), input("f"), input("r"), input("s"));
        Fx {
            ir,
            m,
            clk,
            e,
            f,
            r,
            s,
        }
    }

    impl Fx {
        fn flop(&mut self, name: &str, en: Lit, sync: Option<Lit>) -> SeqId {
            let spec = DffSpec {
                clk: self.clk,
                d: self.s,
                en: Some(en),
                async_ctrl: None,
                sync_ctrl: sync.map(|l| (l, SetReset::Reset)),
            };
            self.ir.dff(self.m, spec, name, None).unwrap().0
        }
    }

    fn gate(fx: &Fx, en: GateEn, name: &str, origin: SeqId) -> GateOp {
        GateOp::Gate {
            m: fx.m,
            clk: fx.clk,
            en,
            name: name.to_owned(),
            origin_of: fx.ir.seq_info(origin).node,
        }
    }

    /// The reason of the check of `rec` applied to a copy of the input of `fx`.
    fn verdict(fx: Fx, rec: GateRecord) -> Result<(), String> {
        let before = subject(fx.ir);
        let mut after = before.clone();
        apply_record(&mut after.ir, &rec).unwrap();
        let check = ClockGateRefinement::new(sc_check::CheckOpts {
            sim_words: 4,
            budget: craft_sat::Budget::conflicts(1000),
            escalation: 0,
            members: 1,
            local: false,
            seed: 7,
        });
        check
            .check(&before, &after, &Arc::new(rec), &Env::default(), 0)
            .map(|_| ())
            .map_err(|e| e.message)
    }

    fn subject(ir: BitIr) -> BitSubject {
        BitSubject {
            ir,
            regions: craft_db::DpRegionTable::default(),
            libs: None,
            tops: vec![],
            kept: vec![],
        }
    }

    const WRONG_EN: &str =
        "pass clock_gate: register q: the enable along its new clock is not its old enable";

    fn mv(seq: SeqId, gate: u32, keep_en: bool, why: Why) -> GateOp {
        GateOp::Move {
            seq,
            gate,
            keep_en,
            why,
        }
    }

    #[test]
    fn an_or_gate_with_the_wrong_reset_fails() {
        let mut d = fx();
        let (e, f, r) = (d.e, d.f, d.r);
        let q = d.flop("q", e, Some(r));
        let m = d.m;
        let rec = GateRecord {
            ops: vec![
                GateOp::Or { m, en: e, srst: f },
                gate(&d, GateEn::Or(0), "g", q),
                mv(q, 0, false, Why::Literal),
            ],
            ..GateRecord::default()
        };
        assert_eq!(verdict(d, rec), Err(WRONG_EN.to_owned()));
    }

    #[test]
    fn the_or_gate_with_the_right_reset_passes() {
        let mut d = fx();
        let (e, r) = (d.e, d.r);
        let q = d.flop("q", e, Some(r));
        let m = d.m;
        let rec = GateRecord {
            ops: vec![
                GateOp::Or { m, en: e, srst: r },
                gate(&d, GateEn::Or(0), "g", q),
                mv(q, 0, false, Why::Literal),
            ],
            ..GateRecord::default()
        };
        assert_eq!(verdict(d, rec), Ok(()));
    }

    #[test]
    fn an_implied_move_that_drops_the_own_enable_fails() {
        let mut d = fx();
        let (e, s, m) = (d.e, d.s, d.m);
        let both = d.ir.and(m, e, s, None).unwrap();
        let q = d.flop("q", both, None);
        let rec = GateRecord {
            ops: vec![
                gate(&d, GateEn::Lit(e), "g", q),
                mv(q, 0, false, Why::Implied(0)),
            ],
            relations: vec![Relation {
                m,
                kind: RelKind::Implies,
                a: both,
                b: e,
            }],
            ..GateRecord::default()
        };
        assert_eq!(verdict(d, rec), Err(WRONG_EN.to_owned()));
    }

    #[test]
    fn an_equality_written_the_other_way_round_passes() {
        let mut d = fx();
        let (e, s, m) = (d.e, d.s, d.m);
        let t = d.ir.xor(m, e, s, None).unwrap();
        let same = d.ir.xor(m, t, s, None).unwrap();
        let q = d.flop("q", same, None);
        let rec = GateRecord {
            ops: vec![
                gate(&d, GateEn::Lit(e), "g", q),
                mv(q, 0, false, Why::Equal(0)),
            ],
            relations: vec![Relation {
                m,
                kind: RelKind::Equal,
                a: e,
                b: same,
            }],
            ..GateRecord::default()
        };
        assert_eq!(verdict(d, rec), Ok(()));
    }

    #[test]
    fn a_flop_moved_twice_is_judged_by_the_last_gate() {
        let mut d = fx();
        let (e, f) = (d.e, d.f);
        let q = d.flop("q", e, None);
        let rec = GateRecord {
            ops: vec![
                gate(&d, GateEn::Lit(e), "g0", q),
                gate(&d, GateEn::Lit(f), "g1", q),
                mv(q, 0, false, Why::Literal),
                mv(q, 1, false, Why::Literal),
            ],
            ..GateRecord::default()
        };
        assert_eq!(verdict(d, rec), Err(WRONG_EN.to_owned()));
    }

    #[test]
    fn a_relation_that_is_in_no_module_fails_before_it_is_proved() {
        let mut d = fx();
        let (e, m) = (d.e, d.m);
        let q = d.flop("q", e, None);
        let far = Lit::new(craft_bit::NodeId::new(9999), false);
        let rec = GateRecord {
            ops: vec![
                gate(&d, GateEn::Lit(e), "g", q),
                mv(q, 0, false, Why::Literal),
            ],
            relations: vec![Relation {
                m,
                kind: RelKind::Implies,
                a: far,
                b: e,
            }],
            ..GateRecord::default()
        };
        assert_eq!(
            verdict(d, rec),
            Err(
                "pass clock_gate: a recorded relation names a literal that is not in module top"
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_relation_no_move_uses_is_proved_and_named_by_its_literals() {
        let mut d = fx();
        let (e, f, m) = (d.e, d.f, d.m);
        let q = d.flop("q", e, None);
        let rec = GateRecord {
            ops: vec![
                gate(&d, GateEn::Lit(e), "g", q),
                mv(q, 0, false, Why::Literal),
            ],
            relations: vec![Relation {
                m,
                kind: RelKind::Implies,
                a: f,
                b: e,
            }],
            ..GateRecord::default()
        };
        assert_eq!(
            verdict(d, rec),
            Err(format!(
                "pass clock_gate: relation {} -> {} in module top does not hold: a counterexample over 2 free signals",
                f.node(),
                e.node()
            ))
        );
    }
}
