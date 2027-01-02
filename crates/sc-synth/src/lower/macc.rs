//! `macc`: a sum of plain and product terms with signs, extensions and shifts, as one counter
//! tree and one final adder.
//!
//! The op states the terms and the lowering expands them one fixed way, with no choice. Each
//! term becomes the addend of an addend tree (see [`tree`](super::tree)): a plain term is the
//! bits of its operand at its shift (the sign bit of a `sext` operand weighs negative), a
//! product term is the rows of the partial products of its two factors, extended to the width of
//! the result first (Baugh-Wooley rows when both factors are stated sign extensions, canonical
//! signed digits for a constant factor, else the unsigned array; the form is read from the `ext`
//! of the term and the ops of the factors, see `ProductForm`), a subtracted term is complemented
//! bits and a borrow in the constant row, and every constant joins that one row. The same
//! builder (`tree_region`) lowers a planned tree of `add`, `sub`, `mul` ops, so the `Sum` region,
//! its record of the addends and its roles are the ones such a tree has; the final adder of the
//! table is an `Add` region inside it. A lone `mul` and an `add` of any arity share only the
//! matrix and the counter tree (`Matrix`, `sum_matrix`).
//!
//! With `log_trees` (the golden side) a `macc` is logged for the proof of its counter tree and
//! final adder (`Lowered::tree_log`, `prove::prove_tree`).

use craft_bit::Lit;
use craft_db::Ext;
use craft_word::{Ext as WExt, OpId, ValueId};

use super::casts::CastFault;
use super::tree::{Leaf, Operands, Term, Tree};
use super::{Lowerer, ModState, R};

/// The literals of an operand extended to `w` bits: the zero extension adds 0, the sign
/// extension repeats the top bit. An operand of `w` bits stays.
fn extended(mut lits: Vec<Lit>, w: usize, ext: WExt) -> Vec<Lit> {
    if lits.len() < w {
        let fill = match (ext, lits.last()) {
            (WExt::Sext, Some(top)) => *top,
            _ => Lit::FALSE,
        };
        lits.resize(w, fill);
    }
    lits
}

impl Lowerer<'_> {
    /// `macc`: all the terms in one matrix, the counter tree of the table and one final adder.
    pub(crate) fn lower_macc(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let terms = self
            .word
            .macc_terms_checked(op)
            .map_err(|e| craft_api::diag::Diagnostic::new(crate::codes::SYN0101, e))?;
        let w = self
            .word
            .value_width(ValueId::new(self.word.op_results(op).start)) as usize;
        let fault = self.cast_fault;
        let mut tree = Tree::default();
        let mut operands = Vec::with_capacity(terms.len());
        let mut leaves: std::collections::BTreeMap<ValueId, Vec<Lit>> =
            std::collections::BTreeMap::new();
        // Operands are lowered first, in term order, so that the region holds only the gates of
        // the sum.
        for t in &terms {
            let a = self.operand(md, t.a)?;
            let b = match t.b {
                Some(b) => Some(self.operand(md, b)?),
                None => None,
            };
            if fault == CastFault::MaccConstantDropped
                && b.is_none()
                && a.iter().all(|l| *l == Lit::FALSE || *l == Lit::TRUE)
            {
                continue;
            }
            let ext = match t.ext {
                WExt::None => Ext::None,
                WExt::Zext => Ext::Zero,
                WExt::Sext => Ext::Sign,
            };
            let neg = t.sub && fault != CastFault::MaccSignDropped;
            let shift = if fault == CastFault::MaccShiftIgnored {
                0
            } else {
                t.shift
            };
            if let (Some(vb), Some(lb)) = (t.b, b) {
                tree.terms.push(Term {
                    neg,
                    shift,
                    leaf: Leaf::Product(op, t.a, vb),
                });
                let form = self.product_form((t.a, vb), t.ext, w);
                operands.push(Operands::Product(
                    extended(a, w, t.ext),
                    extended(lb, w, t.ext),
                    form,
                ));
            } else {
                tree.terms.push(Term {
                    neg,
                    shift,
                    leaf: Leaf::Plain(t.a, ext),
                });
                if self.log_trees {
                    leaves.insert(t.a, a.clone());
                }
                operands.push(Operands::Plain(a));
            }
        }
        self.lower_sum(md, op, &tree, (&operands, leaves))
    }
}
