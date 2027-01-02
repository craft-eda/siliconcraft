//! The terms of a `word.macc`: how they are stored and the rules of a list of terms.
//!
//! The operands of the op are the factors of the terms in order, one value for a plain term and
//! two for a product. The attribute is a range `[start, count]` of the constant pool
//! (`consts_words`) with two words per term: the flags and the shift. The flags are bit 0 (the
//! term is subtracted), bit 1 (the term is a product) and bits 2 and 3 (the extension: 0 none,
//! 1 `zext`, 2 `sext`); every other bit is 0.

use craft_api::diag::Code;

use crate::codes::{WRD0160, WRD0161, WRD0162, WRD0163, WRD0164};
use crate::ids::{OpId, ValueId};
use crate::ir::WordIr;
use crate::op::{Ext, MaccTerm, OpKind};

pub(crate) const SUB: u32 = 1;
pub(crate) const PRODUCT: u32 = 2;
pub(crate) const EXT_SHIFT: u32 = 2;
const EXT_MASK: u32 = 3 << EXT_SHIFT;

/// A term as stored: the flags decoded, the factors not yet attached.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawTerm {
    pub(crate) sub: bool,
    pub(crate) product: bool,
    pub(crate) ext: Ext,
    pub(crate) shift: u32,
}

impl RawTerm {
    /// The number of operands of the term.
    pub(crate) fn operands(self) -> usize {
        1 + usize::from(self.product)
    }
}

/// The flags word of a term.
pub(crate) fn flags_of(t: &MaccTerm) -> u32 {
    (u32::from(t.sub) * SUB) | (u32::from(t.b.is_some()) * PRODUCT) | ((t.ext as u32) << EXT_SHIFT)
}

/// The words of a term list: the flags and the shift of each term.
pub(crate) fn encode(terms: &[MaccTerm]) -> Vec<u32> {
    terms.iter().flat_map(|t| [flags_of(t), t.shift]).collect()
}

/// The operands of a term list in order.
pub(crate) fn operands(terms: &[MaccTerm]) -> Vec<ValueId> {
    terms
        .iter()
        .flat_map(|t| std::iter::once(t.a).chain(t.b))
        .collect()
}

/// The term of a flags word and a shift, or `None` for a bit that no term has or the extension
/// code 3.
pub(crate) fn decode(flags: u32, shift: u32) -> Option<RawTerm> {
    if flags & !(SUB | PRODUCT | EXT_MASK) != 0 {
        return None;
    }
    let ext = match (flags & EXT_MASK) >> EXT_SHIFT {
        0 => Ext::None,
        1 => Ext::Zext,
        2 => Ext::Sext,
        _ => return None,
    };
    Some(RawTerm {
        sub: flags & SUB != 0,
        product: flags & PRODUCT != 0,
        ext,
        shift,
    })
}

impl WordIr {
    /// The stored terms of a `macc` op, or `None` when `op` is no `macc` or its attribute is not
    /// a valid range of terms (the verifier reports that).
    pub(crate) fn macc_raw(&self, op: OpId) -> Option<Vec<RawTerm>> {
        if self.op_kind(op) != OpKind::Macc {
            return None;
        }
        let [start, count] = self.op_attr(op);
        let end = u64::from(start) + u64::from(count);
        if count % 2 != 0 || end > u64::from(self.consts_words.len()) {
            return None;
        }
        (start..start + count)
            .step_by(2)
            .map(|i| decode(*self.consts_words.get(i), *self.consts_words.get(i + 1)))
            .collect()
    }

    /// The words in the constant pool of a `const` op (its value) or a `macc` op (the flags and
    /// the shift of each term), empty when the attribute is not a valid range of the pool.
    pub(crate) fn pool_words(&self, op: OpId) -> Vec<u32> {
        let [start, count] = self.op_attr(op);
        let end = u64::from(start) + u64::from(count);
        if end > u64::from(self.consts_words.len()) {
            return Vec::new();
        }
        (start..start + count)
            .map(|i| *self.consts_words.get(i))
            .collect()
    }

    /// The stored terms of a `macc` op that fit its operands and result: at least one term,
    /// one operand for a plain term and two for a product, a shift below the result width.
    /// The reason is the error.
    pub(crate) fn macc_checked(&self, op: OpId) -> Result<Vec<RawTerm>, String> {
        let raw = self
            .macc_raw(op)
            .ok_or_else(|| format!("{op} is a word.macc whose attribute is no list of terms"))?;
        if raw.is_empty() {
            return Err(format!("{op} is a word.macc with {} terms", raw.len()));
        }
        let want: usize = raw.iter().map(|t| t.operands()).sum();
        let have = self.op_args(op).len();
        if want != have {
            return Err(format!(
                "{op} is a word.macc whose terms take {want} operands, and it has {have}"
            ));
        }
        let w = self.value_width(ValueId::new(self.op_results(op).start));
        if let Some(t) = raw.iter().find(|t| t.shift >= w) {
            return Err(format!(
                "{op} is a word.macc with the shift {} of a {w}-bit result",
                t.shift
            ));
        }
        Ok(raw)
    }

    /// The terms of a `macc` op, in order, with their operands, or the reason that the op does
    /// not fit its terms (none, the operand count, a shift at or above the width).
    ///
    /// # Errors
    /// The reason, as text, for an op that is no `macc` or does not fit its terms.
    pub fn macc_terms_checked(&self, op: OpId) -> Result<Vec<MaccTerm>, String> {
        self.macc_checked(op)?;
        Ok(self.macc_terms(op))
    }

    /// Test hook: replaces the term words of a `macc` op (flags and shift of each term) by
    /// `words`, unchecked, to make the malformed op that a bad checkpoint could hold.
    #[cfg(any(test, feature = "testing"))]
    #[doc(hidden)]
    pub fn set_macc_words_unchecked(&mut self, op: OpId, words: &[u32]) {
        let start = self.consts_words.len();
        for w in words {
            self.consts_words.push(*w);
        }
        let n = self.consts_words.len() - start;
        self.ops_attr.set(op.raw(), [start, n]);
    }

    /// The terms of a `macc` op, in order, with their operands.
    ///
    /// # Panics
    /// Panics when `op` is not a `macc` of a verified IR.
    #[must_use]
    pub fn macc_terms(&self, op: OpId) -> Vec<MaccTerm> {
        let raw = self
            .macc_raw(op)
            .unwrap_or_else(|| panic!("{op} is not a word.macc with valid terms"));
        let args = self.op_args(op);
        let mut at = 0;
        let mut take = || {
            let Some(v) = args.get(at).copied() else {
                panic!("{op} is a word.macc without the operands of its terms");
            };
            at += 1;
            v
        };
        raw.into_iter()
            .map(|t| {
                let a = take();
                let b = t.product.then(&mut take);
                MaccTerm {
                    sub: t.sub,
                    a,
                    b,
                    ext: t.ext,
                    shift: t.shift,
                }
            })
            .collect()
    }
}

/// A term with the widths of its operands, for [`faults`].
#[derive(Copy, Clone, Debug)]
pub(crate) struct TermShape {
    pub(crate) ext: Ext,
    pub(crate) shift: u32,
    pub(crate) wa: u32,
    pub(crate) wb: Option<u32>,
}

/// The rules of a term list of a result of `w` bits: every violation as a code and a message,
/// terms numbered from 0.
pub(crate) fn faults(w: u32, terms: &[TermShape]) -> Vec<(Code, String)> {
    let mut out = Vec::new();
    if terms.is_empty() {
        out.push((
            WRD0160,
            "word.macc has no term, at least 1 is needed".to_owned(),
        ));
    }
    for (i, t) in terms.iter().enumerate() {
        let widths = [Some(t.wa), t.wb];
        let factors = widths.iter().flatten();
        if let Some(x) = factors.clone().find(|x| **x > w) {
            out.push((
                WRD0161,
                format!(
                    "word.macc term {i}: an operand of {x} bits is wider than the {w}-bit result"
                ),
            ));
        }
        let narrower = factors.clone().any(|x| *x < w);
        if narrower && t.ext == Ext::None {
            out.push((
                WRD0162,
                format!(
                    "word.macc term {i}: an operand is narrower than the {w}-bit result and the term has no extension"
                ),
            ));
        }
        if !narrower && t.ext != Ext::None && !factors.clone().any(|x| *x > w) {
            out.push((
                WRD0163,
                format!(
                    "word.macc term {i}: the term names an extension and no operand is narrower than the {w}-bit result"
                ),
            ));
        }
        if t.shift >= w {
            out.push((
                WRD0164,
                format!(
                    "word.macc term {i}: the shift {} is not below the result width {w}",
                    t.shift
                ),
            ));
        }
    }
    out
}
