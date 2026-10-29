//! The self-check of the lowering: the Bit IR against the reference evaluator.
//!
//! For each module, [`self_check`] draws random values for the free values of the Word IR
//! module (its inputs and the results of its registers, latches, clock gates and instances),
//! gives the same bits to the matching cut inputs of the Bit IR module, evaluates the Word IR
//! with [`sc_word::Evaluator`] and the Bit IR with [`sc_check::simulate`], and compares every
//! value on the care bits of the evaluator. The pairing of a value with its literals is the
//! [`ValueMap`](super::ValueMap), which is exact, so no pairing key is needed.
//!
//! This is a check of our own work and never the sign-off verdict.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::BitIr;
use sc_check::{CHK0001, comb_cut, patterns, simulate};
use sc_word::{Bits, Evaluator, OpKind, ValueId, WModuleId, WordIr};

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

/// Checks the lowering of every module. `sim_words` is the number of 64-pattern words per
/// module (`check.sim_words`); `seed` fixes the patterns.
///
/// Returns one `CHK0001` for each value that differs, at most 16 in all, in module and value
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
    let mut found = Vec::new();
    for (wm, bm) in lowered.map.modules() {
        if found.len() >= MAX_REPORTED {
            break;
        }
        check_module(word, lowered, wm, bm, sim_words, seed, &mut found)?;
    }
    found.truncate(MAX_REPORTED);
    Ok(found)
}

fn check_module(
    word: &WordIr,
    lowered: &Lowered,
    wm: WModuleId,
    bm: sc_bit::BModuleId,
    sim_words: u32,
    seed: u64,
    found: &mut Vec<Diagnostic>,
) -> Result<(), Diagnostic> {
    let bit: &BitIr = &lowered.bit;
    let map = &lowered.map;
    let name = word.module_name(wm);
    let cut = comb_cut(bit, bm);
    let row_of: BTreeMap<u32, u32> = (0u32..)
        .zip(&cut.inputs)
        .map(|(i, (_, l))| (l.node().raw(), i))
        .collect();
    let inputs = u32::try_from(cut.inputs.len()).unwrap_or(u32::MAX);
    let pats = patterns(seed ^ (u64::from(wm.raw()) << 32), inputs, sim_words);
    let values = simulate(bit, bm, &cut, &pats)?;
    let evaluator = Evaluator::new(word, wm).map_err(|e| {
        Diagnostic::new(
            SYN0004,
            format!("module {name} cannot be evaluated: {}", e.message),
        )
        .with_payload(serde_json::json!({ "module": name, "code": e.code().as_str() }))
    })?;
    // The free values: inputs and the results of state and instances.
    let mut free: Vec<ValueId> = Vec::new();
    for i in 0..word.op_count() {
        let op = sc_word::OpId::new(i);
        if word.is_alive(op)
            && word.op_module(op) == wm
            && matches!(
                word.op_kind(op),
                OpKind::Input | OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Inst
            )
        {
            free.extend(word.op_results(op).map(ValueId::new));
        }
    }
    let mut reported = std::collections::BTreeSet::new();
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
        let results = evaluator.eval(&given).map_err(|e| {
            Diagnostic::new(
                SYN0004,
                format!("module {name} cannot be evaluated: {}", e.message),
            )
            .with_payload(serde_json::json!({ "module": name, "code": e.code().as_str() }))
        })?;
        for (v, val) in &results {
            let Some(lits) = map.get(*v) else { continue };
            for (k, lit) in (0u32..).zip(lits) {
                if !val.care.bit(k) || reported.contains(v) {
                    continue;
                }
                let want = val.bits.bit(k);
                let got = values.bit(*lit, p);
                if got != Some(want) {
                    reported.insert(*v);
                    found.push(
                        Diagnostic::new(
                            CHK0001,
                            format!(
                                "synth.lower: module {name}: {v} ({}) bit {k} differs on pattern {p}: the evaluator gives {}, the Bit IR gives {}",
                                word.op_kind(word.value_op(*v)).name(),
                                u8::from(want),
                                got.map_or("no value".to_owned(), |g| u8::from(g).to_string()),
                            ),
                        )
                        .with_payload(serde_json::json!({
                            "pass": "synth.lower",
                            "module": name,
                            "value": v.raw(),
                            "bit": k,
                            "pattern": p,
                        })),
                    );
                    if found.len() >= MAX_REPORTED {
                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}
