//! The check of `legalize_dff`: the next state of every flop, and the legality of what is left.
//!
//! [`unfolded`] takes a Bit IR to the form in which no flop has an enable or a synchronous
//! control: the data of each flop is its next state, `sync ? v : en ? d : q`, built with the
//! hashed gates of the adders, which fold constants and `x & !x` and know nothing of the fold
//! rules of the pass.
//! [`LegalizeRefinement`] compares the unfolded input with the unfolded result on random
//! patterns (every output of every module, paired by number, as the other Bit IR rewrites),
//! and [`illegal_controls`] lists the flops of the result that keep a control that no usable
//! flop carries.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::hash::HashTable;
use sc_bit::{BitIr, Lit, NodeKind, SeqId, SeqInfo, SetReset};
use sc_kernel::Env;
use sc_pass::{Check, Mismatch};

use super::{async_kind, enable_stays, sync_stays};
use crate::adders::BitSink;
use crate::codes::SYN0139;
use crate::dce::BitSubject;
use crate::ff_extract::Carriers;
use crate::prefix::GateSink;
use crate::rewrite::bit_check::simulate;

/// The next state of the flop `info` as one literal on `sink`: `sync ? v : en ? d : q` (the
/// enable only, without `with_sync`). The one fold of a flop into its data: the next-state
/// oracle of the check of the pass and the cut of the import of the map are built from it.
///
/// # Errors
/// The error of the sink.
pub(crate) fn next_state<S: GateSink>(
    sink: &mut S,
    info: &SeqInfo,
    with_sync: bool,
) -> Result<Lit, S::Error> {
    let mut d = info.data;
    if let Some(en) = info.en {
        d = sink.mux(en, d, Lit::new(info.node, false))?;
    }
    if let (true, Some((g, sr))) = (with_sync, info.sync_ctrl) {
        let v = if sr == SetReset::Set {
            Lit::TRUE
        } else {
            Lit::FALSE
        };
        d = sink.mux(g, v, d)?;
    }
    Ok(d)
}

/// A copy of `ir` in which no flop has an enable or a synchronous control: the controls are in
/// the data (`sync ? v : en ? d : q`, `next_state`).
///
/// # Errors
/// The error of the Bit IR for a literal that is not valid or a full node table.
pub fn unfolded(ir: &BitIr) -> Result<BitIr, Diagnostic> {
    let mut out = ir.clone();
    let mut tables: BTreeMap<u32, HashTable> = BTreeMap::new();
    for row in 0..ir.seq_count() {
        let seq = SeqId::new(row);
        let Some((m, node)) = ir.seq_live(seq) else {
            continue;
        };
        if ir.node_kind(node) != NodeKind::Dff {
            continue;
        }
        let info = ir.seq_info(seq);
        if info.en.is_none() && info.sync_ctrl.is_none() {
            continue;
        }
        let table = tables.remove(&m.raw()).unwrap_or_default();
        let mut sink = BitSink::with_table(&mut out, m, None, table);
        let d = next_state(&mut sink, &info, true)?;
        tables.insert(m.raw(), sink.into_table());
        out.set_seq_data(seq, d)?;
        if let Some(clk) = info.clk {
            out.set_dff_controls(&[(seq, clk, None)])?;
        }
        out.set_dff_sync(&[(seq, None)])?;
    }
    Ok(out)
}

/// One `SYN0139` for each flop of `ir` that keeps an enable or a synchronous control that no
/// usable flop of `carriers` carries, in element order.
#[must_use]
pub fn illegal_controls(ir: &BitIr, carriers: &Carriers) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for row in 0..ir.seq_count() {
        let seq = SeqId::new(row);
        let Some((m, node)) = ir.seq_live(seq) else {
            continue;
        };
        if ir.node_kind(node) != NodeKind::Dff {
            continue;
        }
        let info = ir.seq_info(seq);
        let (clear, preset) = async_kind(&info);
        let what = if info.en.is_some() && !enable_stays(carriers, &info) {
            "an enable"
        } else if info.sync_ctrl.is_some() && !sync_stays(carriers, &info) {
            "a synchronous control"
        } else {
            continue;
        };
        out.push(Diagnostic::new(
            SYN0139,
            format!(
                "module {}: flop {} keeps {what} that no usable flop carries (async clear {clear}, preset {preset})",
                ir.module_name(m),
                ir.str(ir.seq_name(seq)),
            ),
        ));
    }
    out
}

/// The check of the pass: see the module.
#[derive(Clone, Debug)]
pub struct LegalizeRefinement {
    carriers: Carriers,
}

impl LegalizeRefinement {
    /// The check of a run with `carriers`.
    #[must_use]
    pub fn new(carriers: Carriers) -> LegalizeRefinement {
        LegalizeRefinement { carriers }
    }
}

impl Check<BitSubject> for LegalizeRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        (): &(),
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        // A flop that keeps a control that no usable flop carries is a fault of the pass: the
        // code `SYN0139`, not a difference of function.
        if let Some(d) = illegal_controls(&after.ir, &self.carriers)
            .into_iter()
            .next()
        {
            return Err(d);
        }
        let mut out: Vec<Mismatch> = Vec::new();
        let mut b = before.clone();
        let mut a = after.clone();
        b.ir = unfolded(&before.ir)?;
        a.ir = unfolded(&after.ir)?;
        out.extend(simulate(&b, &a, env, patterns, |_, _, _, _| {})?);
        Ok(out)
    }
}
