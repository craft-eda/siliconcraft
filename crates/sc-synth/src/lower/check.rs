//! The self-check of the lowering: the Bit IR against the reference evaluator.
//!
//! For each module, [`self_check`] draws random values for the free values of the Word IR
//! module (its inputs and the results of its registers, latches, clock gates and instances),
//! gives the same bits to the matching cut inputs of the Bit IR module, evaluates the Word IR
//! with [`sc_word::ParallelEvaluator`] (64 patterns per word, with the value and care rules of
//! [`sc_word::Evaluator`]) and the Bit IR with [`sc_check::simulate`], and compares on the
//! care bits of the evaluator, one word of 64 patterns at a time:
//!
//! - every Word IR value with its literals;
//! - every output of the cut of the Bit IR module: the driver of each output port bit, the
//!   enable and data of each tri-state port, the clock, enable and test enable of each clock
//!   gate, the pins of each instance and fixed cell, and the next state of each flop and
//!   latch. The next state is read from the pins and the present value, with the priority of
//!   the Bit IR (asynchronous control, synchronous control, enable), and compared with
//!   [`sc_word::reg_next_lanes`] and [`sc_word::latch_next_lanes`]; so a wrong polarity of a
//!   reset, a wrong enable or a wrong clock is found.
//!
//! The pairing of a value with its literals is the [`ValueMap`](super::ValueMap), which is
//! exact, so no pairing key is needed. A free value that selects a `onehot_mux` is drawn
//! one-hot on three patterns out of four, because a select that is not one-hot is a don't-care
//! and a random wide select almost never is one-hot.
//!
//! This is a check of our own work and never the sign-off verdict.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{
    BInstId, BModuleId, BPortId, BitPortDir, CellId, Lit, NodeKind, SeqInfo, SetReset, TriId,
};
use sc_check::{CHK0001, Patterns, Values, comb_cut, patterns, simulate};
use sc_kernel::try_map_costed;
use sc_word::{
    OpId, OpKind, ParallelEvaluator, PlaneVals, StrId, ValueId, WModuleId, WordIr,
    latch_next_lanes, reg_next_lanes,
};

use super::Lowered;
use crate::codes::SYN0004;

/// The most mismatches that are reported.
const MAX_REPORTED: usize = 16;

/// The `SplitMix64` output function, for the choice of a one-hot select.
const fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A probe that differs: the label, the pattern, the expected bit, the bit of the Bit IR and
/// the bit index.
type Difference = (String, u32, bool, Option<bool>, u32);

/// What is compared besides the values.
enum Probe {
    /// A pin or port bit that must equal bit `bit` of the Word IR value `value`.
    Eq {
        what: String,
        value: ValueId,
        bit: u32,
        lit: Lit,
    },
    /// The next state of the flops of a register, bit by bit.
    Reg {
        what: String,
        op: OpId,
        bits: Vec<(u32, SeqInfo)>,
    },
    /// The next state of the latches of a latch op, bit by bit.
    Latch {
        what: String,
        op: OpId,
        bits: Vec<(u32, SeqInfo)>,
    },
}

/// The leaf value and bit that bit `k` of `v` comes from through `concat`.
fn bit_source(word: &WordIr, mut v: ValueId, mut k: u32) -> (ValueId, u32) {
    'walk: loop {
        let op = word.value_op(v);
        if word.op_kind(op) != OpKind::Concat {
            return (v, k);
        }
        for a in word.op_args(op).into_iter().rev() {
            let w = word.value_width(a);
            if k < w {
                v = a;
                continue 'walk;
            }
            k -= w;
        }
        return (v, k);
    }
}

/// Checks the lowering of every module. `sim_words` is the number of 64-pattern words per
/// module (`check.sim_words`); `seed` fixes the patterns.
///
/// Returns one `CHK0001` for each value or output that differs, at most 16 in all, in module
/// order. The message names the stage `lower`.
///
/// # Errors
/// `SYN0004` when the evaluator refuses a module, and the `CHK` code of the simulator when it
/// refuses the Bit IR module.
pub fn self_check(
    word: &WordIr,
    lowered: &Lowered,
    sim_words: u32,
    seed: u64,
) -> Result<Vec<Diagnostic>, Diagnostic> {
    self_check_with(word, lowered, sim_words, seed, &|_, _| {})
}

/// [`self_check`] that reports `progress(done, total)` in modules after each module.
///
/// # Errors
/// As [`self_check`].
pub fn self_check_with(
    word: &WordIr,
    lowered: &Lowered,
    sim_words: u32,
    seed: u64,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<Vec<Diagnostic>, Diagnostic> {
    self_check_live(word, lowered, sim_words, seed, progress, &Live::none())
}

/// [`self_check_with`] that opens a unit of `live` named after the module while it is checked.
///
/// # Errors
/// As [`self_check`].
pub fn self_check_live(
    word: &WordIr,
    lowered: &Lowered,
    sim_words: u32,
    seed: u64,
    progress: &(dyn Fn(u64, u64) + Sync),
    live: &Live,
) -> Result<Vec<Diagnostic>, Diagnostic> {
    let _top = tracing::info_span!("self_check", sim_words).entered();
    let mut by_module: BTreeMap<u32, Vec<OpId>> = BTreeMap::new();
    for i in 0..word.op_count() {
        let op = OpId::new(i);
        if word.is_alive(op) {
            by_module
                .entry(word.op_module(op).raw())
                .or_default()
                .push(op);
        }
    }
    let modules: Vec<(WModuleId, BModuleId)> = lowered.map.modules().collect();
    let total = modules.len() as u64;
    progress(0, total);
    let done_count = Mutex::new(0u64);
    let per_module = try_map_costed(
        &modules,
        |(wm, _)| by_module.get(&wm.raw()).map_or(0, Vec::len) as u64 + 1,
        |_, &(wm, bm)| {
            let ops = by_module.get(&wm.raw()).map_or(&[][..], Vec::as_slice);
            let _unit = live.unit(word.module_name(wm));
            let _m = tracing::info_span!(
                "check_module",
                module = word.module_name(wm),
                ops = ops.len()
            )
            .entered();
            let mut local = Vec::new();
            Module {
                word,
                lowered,
                wm,
                bm,
                ops,
            }
            .check(sim_words, seed, &mut local)?;
            let mut n = done_count
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *n += 1;
            progress(*n, total);
            Ok(local)
        },
    )?;
    let mut found: Vec<Diagnostic> = per_module.into_iter().flatten().collect();
    found.truncate(MAX_REPORTED);
    Ok(found)
}

/// One module to check.
struct Module<'a> {
    word: &'a WordIr,
    lowered: &'a Lowered,
    wm: WModuleId,
    bm: BModuleId,
    ops: &'a [OpId],
}

impl Module<'_> {
    fn name(&self) -> &str {
        self.word.module_name(self.wm)
    }

    fn cannot_evaluate(&self, e: &Diagnostic) -> Diagnostic {
        let name = self.name();
        Diagnostic::new(
            SYN0004,
            format!("module {name} cannot be evaluated: {}", e.message),
        )
        .with_payload(serde_json::json!({ "module": name, "code": e.code().as_str() }))
    }

    /// The free values: inputs and the results of state and instances.
    fn free_values(&self) -> Vec<ValueId> {
        let mut free = Vec::new();
        for op in self.ops {
            if matches!(
                self.word.op_kind(*op),
                OpKind::Input | OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Inst
            ) {
                free.extend(self.word.op_results(*op).map(ValueId::new));
            }
        }
        free
    }

    /// The probes of the cut outputs.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of op with outputs")]
    fn probes(&self) -> Vec<Probe> {
        let (word, bit) = (self.word, &self.lowered.bit);
        let map = &self.lowered.map;
        let mut ports: BTreeMap<(String, u32), BPortId> = BTreeMap::new();
        for p in bit.ports_of(self.bm) {
            let i = bit.port_info(p);
            ports.insert((bit.str(i.name).to_owned(), i.bit), p);
        }
        let mut probes = Vec::new();
        let eq = |what: String, value: ValueId, bit: u32, lit: Lit| Probe::Eq {
            what,
            value,
            bit,
            lit,
        };
        for op in self.ops {
            let args = word.op_args(*op);
            match word.op_kind(*op) {
                OpKind::Output => {
                    let name = word.str(StrId::new(word.op_attr(*op)[0]));
                    let v = args[0];
                    for k in 0..word.value_width(v) {
                        let Some(p) = ports.get(&(name.to_owned(), k)) else {
                            continue;
                        };
                        let info = bit.port_info(*p);
                        let what = format!("output port {name}[{k}]");
                        if info.dir == BitPortDir::TriOut {
                            let tri = TriId::new(info.driver);
                            let (leaf, lk) = bit_source(word, v, k);
                            let leaf_op = word.value_op(leaf);
                            if word.op_kind(leaf_op) == OpKind::Tristate {
                                let a = word.op_args(leaf_op);
                                probes.push(eq(format!("{what} enable"), a[0], 0, bit.tri_en(tri)));
                                probes.push(eq(
                                    format!("{what} data"),
                                    a[1],
                                    lk,
                                    bit.tri_data(tri),
                                ));
                            }
                        } else {
                            probes.push(eq(what, v, k, Lit::from_raw(info.driver)));
                        }
                    }
                }
                OpKind::Reg | OpKind::Latch => {
                    let kind = word.op_kind(*op);
                    let v = ValueId::new(word.op_results(*op).start);
                    let Some(lits) = map.get(v) else { continue };
                    let mut bits = Vec::new();
                    let mut name = String::new();
                    for (k, q) in (0u32..).zip(lits) {
                        let Some(seq) = bit.seq_of(q.node()) else {
                            continue;
                        };
                        if k == 0 {
                            bit.str(bit.seq_name(seq)).clone_into(&mut name);
                        }
                        let info = bit.seq_info(seq);
                        if let (OpKind::Reg, Some(c)) = (kind, info.clk) {
                            let what = format!("clock of {}", bit.str(bit.seq_name(seq)));
                            probes.push(eq(what, args[0], 0, c));
                        }
                        bits.push((k, info));
                    }
                    let what = format!("next state of {name}");
                    probes.push(if kind == OpKind::Reg {
                        Probe::Reg {
                            what,
                            op: *op,
                            bits,
                        }
                    } else {
                        Probe::Latch {
                            what,
                            op: *op,
                            bits,
                        }
                    });
                }
                OpKind::ClockGate => {
                    let v = ValueId::new(word.op_results(*op).start);
                    let Some(q) = map.get(v).and_then(|l| l.first()) else {
                        continue;
                    };
                    let Some(seq) = bit.seq_of(q.node()) else {
                        continue;
                    };
                    let name = bit.str(bit.seq_name(seq)).to_owned();
                    let info = bit.seq_info(seq);
                    for (label, a, l) in [
                        ("clock", args[0], info.clk),
                        ("enable", args[1], info.en),
                        ("test enable", args[2], Some(info.data)),
                    ] {
                        if let Some(l) = l {
                            probes.push(eq(format!("{label} of {name}"), a, 0, l));
                        }
                    }
                }
                OpKind::Inst => {
                    let first = word
                        .op_results(*op)
                        .find_map(|r| map.get(ValueId::new(r)).and_then(|l| l.first().copied()));
                    let Some(out) = first else { continue };
                    let [row, _] = bit.fanins(out.node()).map(Lit::raw);
                    let pins: Vec<Lit> = match bit.node_kind(out.node()) {
                        NodeKind::InstOut => bit.inst_inputs(BInstId::new(row)),
                        NodeKind::CellOut => bit.cell_inputs(CellId::new(row)),
                        _ => continue,
                    };
                    let mut at = 0;
                    for (i, a) in args.iter().enumerate() {
                        for k in 0..word.value_width(*a) {
                            if let Some(l) = pins.get(at) {
                                probes.push(eq(
                                    format!("input {at} of instance (argument {i})"),
                                    *a,
                                    k,
                                    *l,
                                ));
                            }
                            at += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        probes
    }

    /// Patterns for the cut: random, with each free select of a `onehot_mux` one-hot on
    /// three patterns of four.
    fn patterns(
        &self,
        cut_inputs: u32,
        row_of: &BTreeMap<u32, u32>,
        free: &BTreeSet<ValueId>,
        words: u32,
        seed: u64,
    ) -> Patterns {
        let base = patterns(seed ^ (u64::from(self.wm.raw()) << 32), cut_inputs, words);
        let mut rows: Vec<u64> = (0..cut_inputs).flat_map(|i| base.row(i).to_vec()).collect();
        let selects: BTreeSet<ValueId> = self
            .ops
            .iter()
            .filter(|o| self.word.op_kind(**o) == OpKind::OnehotMux)
            .map(|o| self.word.op_args(*o)[0])
            .filter(|s| free.contains(s))
            .collect();
        for s in selects {
            let Some(lits) = self.lowered.map.get(s) else {
                continue;
            };
            let idx: Vec<usize> = lits
                .iter()
                .filter_map(|l| row_of.get(&l.node().raw()).map(|r| *r as usize))
                .collect();
            if idx.len() != lits.len() || idx.is_empty() {
                continue;
            }
            for wd in 0..words as usize {
                for b in 0..64u32 {
                    let r =
                        mix(seed ^ (u64::from(s.raw()) << 24) ^ (wd as u64 * 64 + u64::from(b)));
                    if r.trailing_zeros() >= 2 {
                        continue;
                    }
                    let hot = ((r >> 2) % idx.len() as u64) as usize;
                    for (j, row) in idx.iter().enumerate() {
                        let w = &mut rows[row * words as usize + wd];
                        *w = (*w & !(1 << b)) | (u64::from(j == hot) << b);
                    }
                }
            }
        }
        Patterns::from_rows(words, rows).unwrap_or(base)
    }

    #[allow(clippy::too_many_lines, reason = "one pass with a span for each stage")]
    fn check(
        &self,
        sim_words: u32,
        seed: u64,
        found: &mut Vec<Diagnostic>,
    ) -> Result<(), Diagnostic> {
        let (word, bit) = (self.word, &self.lowered.bit);
        let map = &self.lowered.map;
        let name = self.name();
        let cut = {
            let _s = tracing::info_span!("comb_cut").entered();
            comb_cut(bit, self.bm)
        };
        let row_of: BTreeMap<u32, u32> = (0u32..)
            .zip(&cut.inputs)
            .map(|(i, (_, l))| (l.node().raw(), i))
            .collect();
        let inputs = u32::try_from(cut.inputs.len()).unwrap_or(u32::MAX);
        let free = self.free_values();
        let free_set: BTreeSet<ValueId> = free.iter().copied().collect();
        let pats = self.patterns(inputs, &row_of, &free_set, sim_words, seed);
        let values = {
            let _s = tracing::info_span!("simulate", inputs, words = sim_words).entered();
            simulate(bit, self.bm, &cut, &pats)?
        };
        let evaluator =
            ParallelEvaluator::new(word, self.wm).map_err(|e| self.cannot_evaluate(&e))?;
        let probes = {
            let _s = tracing::info_span!("probes").entered();
            self.probes()
        };
        let _compare = tracing::info_span!("evaluate_and_compare", probes = probes.len()).entered();
        let mut reported_values = BTreeSet::new();
        let mut reported_probes = BTreeSet::new();
        for wd in 0..sim_words {
            // The bit planes of the free values: the pattern word of the cut input of each
            // literal, complemented where the literal is.
            let given: Vec<(ValueId, Vec<u64>)> = free
                .iter()
                .filter_map(|v| {
                    let lits = map.get(*v)?;
                    let planes = lits
                        .iter()
                        .map(|l| {
                            row_of.get(&l.node().raw()).map_or(0, |row| {
                                pats.row(*row)[wd as usize] ^ if l.is_compl() { !0 } else { 0 }
                            })
                        })
                        .collect();
                    Some((*v, planes))
                })
                .collect();
            let refs: Vec<(ValueId, &[u64])> =
                given.iter().map(|(v, p)| (*v, p.as_slice())).collect();
            let results = evaluator
                .eval(&refs)
                .map_err(|e| self.cannot_evaluate(&e))?;
            // The first difference of each value and probe in this word, reported in the
            // order of one pattern at a time: by pattern, then values, then probes.
            let mut cands: Vec<Candidate> = Vec::new();
            for (v, lanes) in results.iter() {
                if reported_values.contains(&v) {
                    continue;
                }
                let Some(lits) = map.get(v) else { continue };
                let words = (0u32..).zip(lits).filter_map(|(k, lit)| {
                    let care = *lanes.care.get(k as usize)?;
                    Some((k, care, lanes.bits[k as usize], values.word(*lit, wd)))
                });
                let Some((lane, k)) = first_difference(words) else {
                    continue;
                };
                let p = wd * 64 + lane;
                let want = lanes.bits[k as usize] >> lane & 1 == 1;
                let got = values.bit(lits[k as usize], p);
                let what = format!("{v} ({}) bit {k}", word.op_kind(word.value_op(v)).name());
                cands.push(Candidate {
                    p,
                    stage: 0,
                    index: cands.len(),
                    mark: Mark::Value(v),
                    diagnostic: mismatch(name, &what, p, want, got, Some(v.raw()), k),
                });
            }
            for (i, probe) in probes.iter().enumerate() {
                if reported_probes.contains(&i) {
                    continue;
                }
                let bad = self.probe_difference(probe, &results, &values, wd)?;
                if let Some((what, p, want, got, k)) = bad {
                    cands.push(Candidate {
                        p,
                        stage: 1,
                        index: i,
                        mark: Mark::Probe(i),
                        diagnostic: mismatch(name, &what, p, want, got, None, k),
                    });
                }
            }
            cands.sort_by_key(|c| (c.p, c.stage, c.index));
            for c in cands {
                match c.mark {
                    Mark::Value(v) => reported_values.insert(v),
                    Mark::Probe(i) => reported_probes.insert(i),
                };
                found.push(c.diagnostic);
                if found.len() >= MAX_REPORTED {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// The first pattern of word `wd` where a probe differs, as the label, the pattern, the
    /// expected bit, the bit of the Bit IR and the bit index.
    fn probe_difference(
        &self,
        probe: &Probe,
        results: &PlaneVals<'_>,
        values: &Values,
        wd: u32,
    ) -> Result<Option<Difference>, Diagnostic> {
        match probe {
            Probe::Eq {
                what,
                value,
                bit,
                lit,
            } => {
                let Some(v) = results.get(*value) else {
                    return Ok(None);
                };
                let Some(care) = v.care.get(*bit as usize) else {
                    return Ok(None);
                };
                let one = (*bit, *care, v.bits[*bit as usize], values.word(*lit, wd));
                Ok(first_difference(std::iter::once(one)).map(|(lane, _)| {
                    let p = wd * 64 + lane;
                    let want = v.bits[*bit as usize] >> lane & 1 == 1;
                    (what.clone(), p, want, values.bit(*lit, p), *bit)
                }))
            }
            Probe::Reg { what, op, bits } | Probe::Latch { what, op, bits } => {
                let next = if matches!(probe, Probe::Reg { .. }) {
                    reg_next_lanes(self.word, *op, results)
                } else {
                    latch_next_lanes(self.word, *op, results)
                }
                .map_err(|e| self.cannot_evaluate(&e))?;
                let words = bits.iter().filter_map(|(k, info)| {
                    let care = *next.care.get(*k as usize)?;
                    Some((
                        *k,
                        care,
                        next.bits[*k as usize],
                        next_state_word(info, values, wd),
                    ))
                });
                let Some((lane, k)) = first_difference(words) else {
                    return Ok(None);
                };
                let p = wd * 64 + lane;
                let want = next.bits[k as usize] >> lane & 1 == 1;
                let info = bits.iter().find(|(j, _)| *j == k).map(|(_, i)| i);
                // A pin that was not simulated gives no value, as the word form decided.
                let got = info
                    .filter(|i| next_state_word(i, values, wd).is_some())
                    .and_then(|i| next_state(i, values, p));
                Ok(Some((format!("{what} bit {k}"), p, want, got, k)))
            }
        }
    }
}

/// A difference found in one word of patterns, with its place in the order of reports.
struct Candidate {
    p: u32,
    /// 0 for a value, 1 for a probe.
    stage: u8,
    index: usize,
    mark: Mark,
    diagnostic: Diagnostic,
}

/// What a reported difference is, so that it is reported once.
enum Mark {
    Value(ValueId),
    Probe(usize),
}

/// The lowest pattern of a word where the expected planes and the planes of the Bit IR
/// differ on a care bit, and the lowest bit index that differs in it. Each item is a bit
/// index, its care plane, its expected plane and the plane of the Bit IR, which is `None` for
/// a node that was not simulated: it differs wherever the bit is cared about.
fn first_difference(
    items: impl Iterator<Item = (u32, u64, u64, Option<u64>)>,
) -> Option<(u32, u32)> {
    let mut best: Option<(u32, u32)> = None;
    for (k, care, want, got) in items {
        let diff = match got {
            Some(g) => care & (want ^ g),
            None => care,
        };
        if diff != 0 {
            let lane = diff.trailing_zeros();
            if best.is_none_or(|(l, _)| lane < l) {
                best = Some((lane, k));
            }
        }
    }
    best
}

/// The next state of a flop or latch on the 64 patterns of word `wd`: [`next_state`] on each
/// bit of the word. `None` when a pin was not simulated.
fn next_state_word(info: &SeqInfo, values: &Values, wd: u32) -> Option<u64> {
    let q = values.word(Lit::new(info.node, false), wd)?;
    let data = values.word(info.data, wd);
    if info.kind == NodeKind::Latch {
        let en = values.word(info.en?, wd)?;
        return Some((en & data?) | (!en & q));
    }
    let mut undecided = !0u64;
    let mut out = 0u64;
    for ctrl in [info.async_ctrl, info.sync_ctrl].into_iter().flatten() {
        let c = values.word(ctrl.0, wd)?;
        if ctrl.1 == SetReset::Set {
            out |= undecided & c;
        }
        undecided &= !c;
    }
    if let Some(en) = info.en {
        let e = values.word(en, wd)?;
        out |= undecided & !e & q;
        undecided &= e;
    }
    Some(out | (undecided & data?))
}

/// The next state of a flop or latch on pattern `p`, from its pins and its present value.
fn next_state(info: &SeqInfo, values: &Values, p: u32) -> Option<bool> {
    let q = values.bit(Lit::new(info.node, false), p)?;
    if info.kind == NodeKind::Latch {
        let en = values.bit(info.en?, p)?;
        return if en {
            values.bit(info.data, p)
        } else {
            Some(q)
        };
    }
    for ctrl in [info.async_ctrl, info.sync_ctrl].into_iter().flatten() {
        if values.bit(ctrl.0, p)? {
            return Some(ctrl.1 == SetReset::Set);
        }
    }
    if let Some(en) = info.en
        && !values.bit(en, p)?
    {
        return Some(q);
    }
    values.bit(info.data, p)
}

fn mismatch(
    module: &str,
    what: &str,
    p: u32,
    want: bool,
    got: Option<bool>,
    value: Option<u32>,
    bit: u32,
) -> Diagnostic {
    Diagnostic::new(
        CHK0001,
        format!(
            "stage `lower`: module {module}: {what} differs on pattern {p}: the evaluator gives {}, the Bit IR gives {}",
            u8::from(want),
            got.map_or("no value".to_owned(), |g| u8::from(g).to_string()),
        ),
    )
    .with_payload({
        let mut payload = serde_json::json!({
            "pass": "lower",
            "module": module,
            "what": what,
            "bit": bit,
            "pattern": p,
        });
        if let Some(v) = value {
            payload["value"] = v.into();
        }
        payload
    })
}
