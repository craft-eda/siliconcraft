//! The self-check of the lowering: the Bit IR against the reference evaluator.
//!
//! For each module, [`self_check`] draws random values for the free values of the Word IR
//! module (its inputs and the results of its registers, latches, clock gates and instances),
//! gives the same bits to the matching cut inputs of the Bit IR module, evaluates the Word IR
//! with [`sc_word::Evaluator`] and the Bit IR with [`sc_check::simulate`], and compares on the
//! care bits of the evaluator:
//!
//! - every Word IR value with its literals;
//! - every output of the cut of the Bit IR module: the driver of each output port bit, the
//!   enable and data of each tri-state port, the clock, enable and test enable of each clock
//!   gate, the pins of each instance and fixed cell, and the next state of each flop and
//!   latch. The next state is read from the pins and the present value, with the priority of
//!   the Bit IR (asynchronous control, synchronous control, enable), and compared with
//!   [`sc_word::reg_next`] and [`sc_word::latch_next`]; so a wrong polarity of a reset, a wrong
//!   enable or a wrong clock is found.
//!
//! The pairing of a value with its literals is the [`ValueMap`](super::ValueMap), which is
//! exact, so no pairing key is needed. A free value that selects a `onehot_mux` is drawn
//! one-hot on three patterns out of four, because a select that is not one-hot is a don't-care
//! and a random wide select almost never is one-hot.
//!
//! This is a check of our own work and never the sign-off verdict.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::{
    BInstId, BModuleId, BPortId, BitPortDir, CellId, Lit, NodeKind, SeqInfo, SetReset, TriId,
};
use sc_check::{CHK0001, Patterns, Values, comb_cut, patterns, simulate};
use sc_word::{
    Bits, Evaluator, OpId, OpKind, StrId, Val, ValueId, WModuleId, WordIr, latch_next, reg_next,
};

use super::Lowered;
use crate::codes::SYN0004;

/// The most mismatches that are reported.
const MAX_REPORTED: usize = 16;

/// The bits `bits`, least significant first, as a value.
fn to_bits(bits: &[bool]) -> Bits {
    let width = u32::try_from(bits.len()).unwrap_or(u32::MAX);
    let mut words = vec![0u32; bits.len().div_ceil(32)];
    for (k, b) in bits.iter().enumerate() {
        if *b {
            words[k / 32] |= 1 << (k % 32);
        }
    }
    Bits::from_words(width, &words).unwrap_or_else(|_| Bits::zero(width))
}

/// The `SplitMix64` output function, for the choice of a one-hot select.
const fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A probe that differs: the label, the expected bit, the bit of the Bit IR and the bit index.
type Difference = (String, bool, Option<bool>, u32);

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
/// order. The message names `synth.lower`.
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
    let mut found = Vec::new();
    for (wm, bm) in lowered.map.modules() {
        if found.len() >= MAX_REPORTED {
            break;
        }
        let ops = by_module.get(&wm.raw()).map_or(&[][..], Vec::as_slice);
        Module {
            word,
            lowered,
            wm,
            bm,
            ops,
        }
        .check(sim_words, seed, &mut found)?;
    }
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

    fn check(
        &self,
        sim_words: u32,
        seed: u64,
        found: &mut Vec<Diagnostic>,
    ) -> Result<(), Diagnostic> {
        let (word, bit) = (self.word, &self.lowered.bit);
        let map = &self.lowered.map;
        let name = self.name();
        let cut = comb_cut(bit, self.bm);
        let row_of: BTreeMap<u32, u32> = (0u32..)
            .zip(&cut.inputs)
            .map(|(i, (_, l))| (l.node().raw(), i))
            .collect();
        let inputs = u32::try_from(cut.inputs.len()).unwrap_or(u32::MAX);
        let free = self.free_values();
        let free_set: BTreeSet<ValueId> = free.iter().copied().collect();
        let pats = self.patterns(inputs, &row_of, &free_set, sim_words, seed);
        let values = simulate(bit, self.bm, &cut, &pats)?;
        let evaluator = Evaluator::new(word, self.wm).map_err(|e| self.cannot_evaluate(&e))?;
        let probes = self.probes();
        let mut reported_values = BTreeSet::new();
        let mut reported_probes = BTreeSet::new();
        for p in 0..sim_words.saturating_mul(64) {
            let mut given = Vec::with_capacity(free.len());
            for v in &free {
                let Some(lits) = map.get(*v) else { continue };
                let bits: Vec<bool> = lits
                    .iter()
                    .map(|l| {
                        row_of
                            .get(&l.node().raw())
                            .is_some_and(|row| pats.bit(*row, p) ^ l.is_compl())
                    })
                    .collect();
                given.push((*v, to_bits(&bits)));
            }
            let mut results = evaluator
                .eval(&given)
                .map_err(|e| self.cannot_evaluate(&e))?;
            for (v, b) in &given {
                if lookup(&results, *v).is_none() {
                    results.push((*v, Val::known(b.clone())));
                }
            }
            results.sort_by_key(|(v, _)| *v);
            for (v, val) in &results {
                if reported_values.contains(v) {
                    continue;
                }
                let Some(lits) = map.get(*v) else { continue };
                for (k, lit) in (0u32..).zip(lits) {
                    if !val.care.bit(k) {
                        continue;
                    }
                    let want = val.bits.bit(k);
                    let got = values.bit(*lit, p);
                    if got != Some(want) {
                        reported_values.insert(*v);
                        let what =
                            format!("{v} ({}) bit {k}", word.op_kind(word.value_op(*v)).name());
                        found.push(mismatch(name, &what, p, want, got, Some(v.raw()), k));
                        break;
                    }
                }
                if found.len() >= MAX_REPORTED {
                    return Ok(());
                }
            }
            for (i, probe) in probes.iter().enumerate() {
                if reported_probes.contains(&i) {
                    continue;
                }
                let bad = self.probe_difference(probe, &results, &values, p)?;
                if let Some((what, want, got, k)) = bad {
                    reported_probes.insert(i);
                    found.push(mismatch(name, &what, p, want, got, None, k));
                    if found.len() >= MAX_REPORTED {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    /// The first bit of a probe that differs on pattern `p`, as the label, the expected bit,
    /// the bit of the Bit IR and the bit index.
    fn probe_difference(
        &self,
        probe: &Probe,
        results: &[(ValueId, Val)],
        values: &Values,
        p: u32,
    ) -> Result<Option<Difference>, Diagnostic> {
        match probe {
            Probe::Eq {
                what,
                value,
                bit,
                lit,
            } => {
                let Some(v) = lookup(results, *value) else {
                    return Ok(None);
                };
                if !v.care.bit(*bit) {
                    return Ok(None);
                }
                let (want, got) = (v.bits.bit(*bit), values.bit(*lit, p));
                Ok((got != Some(want)).then(|| (what.clone(), want, got, *bit)))
            }
            Probe::Reg { what, op, bits } | Probe::Latch { what, op, bits } => {
                let next = if matches!(probe, Probe::Reg { .. }) {
                    reg_next(self.word, *op, results)
                } else {
                    latch_next(self.word, *op, results)
                }
                .map_err(|e| self.cannot_evaluate(&e))?;
                for (k, info) in bits {
                    if !next.care.bit(*k) {
                        continue;
                    }
                    let want = next.bits.bit(*k);
                    let got = next_state(info, values, p);
                    if got != Some(want) {
                        return Ok(Some((format!("{what} bit {k}"), want, got, *k)));
                    }
                }
                Ok(None)
            }
        }
    }
}

fn lookup(results: &[(ValueId, Val)], v: ValueId) -> Option<&Val> {
    results
        .binary_search_by_key(&v, |(id, _)| *id)
        .ok()
        .map(|i| &results[i].1)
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
            "synth.lower: module {module}: {what} differs on pattern {p}: the evaluator gives {}, the Bit IR gives {}",
            u8::from(want),
            got.map_or("no value".to_owned(), |g| u8::from(g).to_string()),
        ),
    )
    .with_payload({
        let mut payload = serde_json::json!({
            "pass": "synth.lower",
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
