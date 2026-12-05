//! The builder of addend trees: the terms of a sum, products and constants as the rows of one
//! [`Matrix`], one counter tree and one final adder.
//!
//! The terms come from a `macc` op (`lower/macc.rs`); the pass `csa_merge` finds the trees. A
//! plain term is the bits of its operand at its shift (the sign bit of a sign extension weighs
//! `-2^(n-1)`, a borrow in the constant row, exact modulo `2^w` for every `w >= n`), a product
//! term is the rows of the partial products of its two factors, a subtracted bit is a
//! complemented bit and a borrow in the constant row, and every constant joins one constant row.
//!
//! The record of the tree (one `Addend` for each term, with its sign, extension and shift, and
//! the boundary signals by the roles `FuseA` and `FuseB`) goes on the `Sum` region of the tree,
//! which holds the partial products and the counters; the final adder is an `Add` region
//! inside it.

#![allow(
    clippy::many_single_char_names,
    reason = "w width, m module, a b factors, k addend, i bit, d digit, x operand"
)]

use std::collections::BTreeMap;

use sc_bit::{BModuleId, Lit};
use sc_core::id::DpRegionId;
use sc_db::{Addend, Ext, Role};
use sc_word::{OpId, ValueId};

use super::arith::SumBuilt;
use super::casts::CastFault;
use super::mul::{Matrix, const_bits, csd, sign_width};
use super::{Lowerer, ModState, R};

/// What one addend of a tree is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Leaf {
    /// A value, extended to the width of the root.
    Plain(ValueId, Ext),
    /// The product of two values of the width of the root (the op is the `mul`).
    Product(OpId, ValueId, ValueId),
}

/// One addend: a leaf, shifted left and added or subtracted.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Term {
    pub(crate) neg: bool,
    pub(crate) shift: u32,
    pub(crate) leaf: Leaf,
}

/// A tree to lower: its addends, in the order of the sum.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tree {
    pub(crate) terms: Vec<Term>,
}

/// The operand literals of one addend.
pub(super) enum Operands {
    /// The literals of a plain operand.
    Plain(Vec<Lit>),
    /// The literals of the two factors of a product.
    Product(Vec<Lit>, Vec<Lit>),
}

/// The matrix of a tree, the operand roles and the addends of its record.
type BuiltTree = (Matrix, Vec<(Role, Lit)>, Vec<Addend>);

impl Lowerer<'_> {
    /// The rows of the partial products of `a * b` (both of the width of the matrix) at the
    /// columns from `shift`, added or, with `neg`, subtracted. Both operands sign extensions:
    /// the Baugh-Wooley array, where the sign bits weigh `-2^(n-1)` and `-2^(k-1)`; otherwise
    /// the unsigned array. Returns the widths and signs the record keeps.
    #[allow(
        clippy::too_many_arguments,
        reason = "the module, matrix, factors, sign, shift and region of one product"
    )]
    fn push_product(
        &mut self,
        m: BModuleId,
        mat: &mut Matrix,
        a: &[Lit],
        b: &[Lit],
        neg: bool,
        shift: usize,
        dp: Option<DpRegionId>,
    ) -> R<(usize, usize, bool)> {
        let w = a.len();
        if let (Some(n), Some(k)) = (sign_width(a), sign_width(b)) {
            // Fault of the tests: the sign bits keep a positive weight.
            let positive_sign = self.cast_fault == CastFault::MaccBaughWooleySignPositive;
            for (i, x) in a.iter().enumerate().take(n) {
                for (j, y) in b.iter().enumerate().take(k) {
                    let col = i + j + shift;
                    if col >= w {
                        continue;
                    }
                    let pp = self.and(m, *x, *y, dp)?;
                    let sign_row = (i == n - 1) != (j == k - 1);
                    mat.put(col, pp, neg ^ (sign_row && !positive_sign));
                }
            }
            return Ok((n, k, true));
        }
        for (i, x) in a.iter().enumerate() {
            for (j, y) in b.iter().enumerate() {
                let col = i + j + shift;
                if col >= w {
                    break;
                }
                let pp = self.and(m, *x, *y, dp)?;
                mat.put(col, pp, neg);
            }
        }
        Ok((w, w, false))
    }

    /// The root of a sum: all the rows in one matrix, the counter tree in the `Sum` region and
    /// one adder after it, an `Add` region inside the `Sum` region. With `log_trees` (the golden
    /// side) no region is made and the tree is logged for its proof; `leaves` holds the operand
    /// literals of the plain terms by value.
    pub(super) fn lower_sum(
        &mut self,
        md: &ModState,
        op: OpId,
        tree: &Tree,
        (operands, leaves): (&[Operands], BTreeMap<ValueId, Vec<Lit>>),
    ) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let w = self
            .word
            .op_results(op)
            .next()
            .map_or(0, |v| self.word.value_width(ValueId::new(v))) as usize;
        let m = md.b;
        let product = tree
            .terms
            .iter()
            .any(|t| matches!(t.leaf, Leaf::Product(..)));
        if self.log_trees {
            // The golden side makes no region: the same rows, one adder.
            let (mat, ..) = self.build_tree(m, w, tree, operands, dp)?;
            return self.sum_logged_tree(m, mat, dp, op, w, (leaves, product));
        }
        self.tree_region(m, w, dp, tree, operands)
    }

    /// The `Sum` region of a tree: the rows of its matrix, the counter tree and the final
    /// adder, with the record of the addends and the roles. The one builder of the addend trees
    /// and of the `macc` op.
    pub(super) fn tree_region(
        &mut self,
        m: BModuleId,
        w: usize,
        dp: Option<DpRegionId>,
        tree: &Tree,
        operands: &[Operands],
    ) -> R<Vec<Lit>> {
        self.in_sum_region(m, w, dp, |lw, tag| {
            let (mat, roles, addends) = lw.build_tree(m, w, tree, operands, tag)?;
            let sum = lw.sum_matrix(m, mat, tag)?;
            Ok(SumBuilt {
                sum,
                roles,
                addends,
            })
        })
    }

    /// The rows of the matrix of a tree, the operand roles and the addends of its record.
    #[allow(
        clippy::too_many_lines,
        reason = "the addends of one tree in the order of the sum"
    )]
    fn build_tree(
        &mut self,
        m: BModuleId,
        w: usize,
        tree: &Tree,
        operands: &[Operands],
        dp: Option<DpRegionId>,
    ) -> R<BuiltTree> {
        let mut mat = Matrix::new(w);
        mat.sub_pow_noop = self.cast_fault == CastFault::MaccSubPowNoop;
        let mut addends: Vec<Addend> = Vec::with_capacity(tree.terms.len());
        let mut roles: Vec<(Role, Lit)> = Vec::new();
        for (k, (t, ops)) in tree.terms.iter().zip(operands).enumerate() {
            let kk = u32::try_from(k).unwrap_or(u32::MAX);
            let sh = t.shift as usize;
            match (t.leaf, ops) {
                (Leaf::Plain(_, ext), Operands::Plain(lits)) => {
                    let n = lits.len();
                    for (i, l) in lits.iter().enumerate() {
                        // The sign bit of a sign extension weighs `-2^(n-1)`.
                        let sign = ext == Ext::Sign && i + 1 == n;
                        mat.put(i + sh, *l, t.neg ^ sign);
                        roles.push((Role::FuseA(kk, u32::try_from(i).unwrap_or(u32::MAX)), *l));
                    }
                    addends.push(Addend {
                        neg: t.neg,
                        product: false,
                        ext,
                        width_a: u32::try_from(n).unwrap_or(u32::MAX),
                        width_b: 0,
                        signed_a: false,
                        signed_b: false,
                        shift: t.shift,
                        constant: false,
                    });
                }
                (Leaf::Product(..), Operands::Product(la, lb)) => {
                    let split = match (const_bits(la), const_bits(lb)) {
                        (_, Some(c)) => Some((la, lb, c)),
                        (Some(c), None) => Some((lb, la, c)),
                        _ => None,
                    };
                    if let Some((x, cl, c)) = split {
                        // A product by a constant: the shifted copies of the operand of the
                        // canonical signed digits of the constant are rows of this matrix.
                        let flip = self.cast_fault == CastFault::MaccCsdSignFlipped;
                        for (d, negative) in csd(&c) {
                            for (i, l) in x.iter().enumerate() {
                                mat.put(i + d + sh, *l, t.neg ^ negative ^ flip);
                            }
                        }
                        for (i, l) in x.iter().enumerate() {
                            roles.push((Role::FuseA(kk, u32::try_from(i).unwrap_or(u32::MAX)), *l));
                        }
                        for (i, l) in cl.iter().enumerate() {
                            roles.push((Role::FuseB(kk, u32::try_from(i).unwrap_or(u32::MAX)), *l));
                        }
                        let n = u32::try_from(w).unwrap_or(u32::MAX);
                        addends.push(Addend {
                            neg: t.neg,
                            product: true,
                            ext: Ext::None,
                            width_a: n,
                            width_b: n,
                            signed_a: false,
                            signed_b: false,
                            shift: t.shift,
                            constant: true,
                        });
                        continue;
                    }
                    let (wa, wb, signed) = self.push_product(m, &mut mat, la, lb, t.neg, sh, dp)?;
                    for (i, x) in la.iter().take(wa).enumerate() {
                        roles.push((Role::FuseA(kk, u32::try_from(i).unwrap_or(u32::MAX)), *x));
                    }
                    for (i, x) in lb.iter().take(wb).enumerate() {
                        roles.push((Role::FuseB(kk, u32::try_from(i).unwrap_or(u32::MAX)), *x));
                    }
                    addends.push(Addend {
                        neg: t.neg,
                        product: true,
                        ext: Ext::None,
                        width_a: u32::try_from(wa).unwrap_or(u32::MAX),
                        width_b: u32::try_from(wb).unwrap_or(u32::MAX),
                        signed_a: signed,
                        signed_b: signed,
                        shift: t.shift,
                        constant: false,
                    });
                }
                // The operands are made from the leaves, one for one.
                _ => {}
            }
        }
        Ok((mat, roles, addends))
    }

    /// [`Lowerer::sum_matrix`] of a tree that is logged for the proof of the golden side: a tree
    /// with a product is noted as such (its proof is out of scope, so its cells are not kept),
    /// any other tree with its operands, adders, rows and sum.
    fn sum_logged_tree(
        &mut self,
        m: BModuleId,
        mat: Matrix,
        dp: Option<DpRegionId>,
        root: OpId,
        width: usize,
        (leaves, product): (BTreeMap<ValueId, Vec<Lit>>, bool),
    ) -> R<Vec<Lit>> {
        if product {
            let sum = self.sum_matrix(m, mat, dp)?;
            self.tree_log.push(super::prove::TreeLog {
                root,
                width,
                product,
                leaves: BTreeMap::new(),
                cells: Vec::new(),
                a: Vec::new(),
                b: Vec::new(),
                sum: sum.clone(),
            });
            return Ok(sum);
        }
        let (sum, logged) = self.sum_logged(m, mat, dp)?;
        if let Some((cells, rows)) = logged {
            self.tree_log.push(super::prove::TreeLog {
                root,
                width,
                product,
                leaves,
                cells,
                a: rows.a,
                b: rows.b,
                sum: sum.clone(),
            });
        }
        Ok(sum)
    }
}
