//! Addend trees: a sum of several operands, products and constants is one counter tree and one
//! final adder.
//!
//! The frontend builds `a + b + c` as two nested two-operand `add`s, and `a * b + c` as a `mul`
//! under an `add`. Each carry-propagate adder in the middle of such a sum is waste, because the
//! sum modulo `2^w` of the root does not depend on where the carries are resolved. This pass
//! finds the maximal tree of ops whose values are only addends of the root's sum and lowers it
//! as the rows of one [`Matrix`], so that one Dadda tree and one adder follow.
//!
//! A tree is made of `add`, `sub`, `neg` (a sign for each branch), `mul` (a product, the rows
//! of the partial products) and `shl` by a constant (an offset of the columns). An operand
//! that is the zero or sign extension of a narrower value is one addend whose columns above
//! the narrow value are not rows: the zero extension has none, the sign extension counts the
//! sign bit with the negative weight `-2^(n-1)` (`!x 2^(n-1) - 2^(n-1)`, a borrow in the
//! constant row), exact modulo `2^w` for every `w >= n`. A subtracted bit is a complemented
//! bit and a borrow in the constant row. Every constant joins one constant row.
//!
//! Every internal value has exactly one reader, which is the next node of the tree; a value
//! with another reader ends the tree there, becomes an operand of the outer tree and is
//! lowered once, by its own tree or op, so no logic is duplicated. All nodes of a tree have
//! the width `w` of the root (the Word IR types `add`, `sub`, `neg`, `mul` and `shl` that
//! way), except the operand of an extension: that value is narrower than `w` and stays an
//! operand whatever op makes it, because the truncation at its own width does not commute
//! with the sum of the root. A value that is wider than `w` is only reached through a
//! `extract`, which is an operand as well.
//!
//! A tree is lowered this way when it has three addends or more, or a product; with fewer
//! plain addends it is the adder that it always was. The record of the tree (one `Addend` for
//! each operand or product, with its sign, extension and shift, and the boundary signals by
//! the roles `FuseA` and `FuseB`) goes on the `Sum` region of the tree, which holds the partial
//! products and the counters; the final adder is an `Add` region inside it.

#![allow(
    clippy::many_single_char_names,
    reason = "w width, m module, a b factors, k addend, i bit, d digit, x operand"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::{BModuleId, Lit};
use sc_core::id::DpRegionId;
use sc_db::{Addend, Ext, Role};
use sc_word::{OpId, OpKind, ValueId, WModuleId};

use super::arith::SumBuilt;
use super::casts::CastFault;
use super::mul::{Matrix, const_bits, csd, sign_width};
use super::{Lowerer, ModState, R, Trees};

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

impl Tree {
    /// The values the root has to wait for.
    pub(crate) fn leaves(&self) -> Vec<ValueId> {
        let mut v = Vec::new();
        for t in &self.terms {
            match t.leaf {
                Leaf::Plain(x, _) => v.push(x),
                Leaf::Product(_, a, b) => v.extend([a, b]),
            }
        }
        v
    }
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

/// The readers of each value of a module.
struct Readers {
    list: BTreeMap<ValueId, Vec<OpId>>,
}

impl Lowerer<'_> {
    /// The shift of a `shl` whose amount is a constant (`u32::MAX` for a huge one), or `None`.
    fn const_shift(&self, op: OpId) -> Option<u32> {
        if self.word.op_kind(op) != OpKind::Shl {
            return None;
        }
        let args = self.word.op_args(op);
        let amount = self.word.value_op(*args.get(1)?);
        if self.word.op_kind(amount) != OpKind::Const {
            return None;
        }
        let bits = self.word.const_bits(amount);
        let w = bits.words();
        Some(match w {
            [] => 0,
            [x, rest @ ..] if rest.iter().all(|r| *r == 0) => *x,
            _ => u32::MAX,
        })
    }

    /// True when the value `v` is a node inside a tree: its only reader is an `add`, `sub` or
    /// `neg`, or a constant `shl` that is inside one in turn.
    fn absorbed(&self, rd: &Readers, v: ValueId) -> bool {
        let Some(list) = rd.list.get(&v) else {
            return false;
        };
        let [r] = list.as_slice() else {
            return false;
        };
        match self.word.op_kind(*r) {
            OpKind::Add | OpKind::Sub | OpKind::Neg => true,
            OpKind::Shl => {
                self.const_shift(*r).is_some()
                    && self.word.op_args(*r).first() == Some(&v)
                    && self
                        .word
                        .op_results(*r)
                        .next()
                        .is_some_and(|x| self.absorbed(rd, ValueId::new(x)))
            }
            _ => false,
        }
    }

    /// Collects the addends of the value `v` (sign `neg`, shifted by `shift`) into `out`, and
    /// the ops that are inside the tree into `skip`.
    #[allow(
        clippy::too_many_arguments,
        reason = "the tree walk: readers, width, value, sign, shift and the two outputs"
    )]
    fn collect(
        &self,
        rd: &Readers,
        w: u32,
        v: ValueId,
        neg: bool,
        shift: u32,
        out: &mut Vec<Term>,
        skip: &mut Vec<OpId>,
    ) {
        let op = self.word.value_op(v);
        let plain = |out: &mut Vec<Term>| {
            out.push(Term {
                neg,
                shift,
                leaf: Leaf::Plain(v, Ext::None),
            });
        };
        // Only a value with one reader, of the width of the root, in this module, is inside.
        let inner = rd.list.get(&v).is_some_and(|l| l.len() == 1) && self.word.value_width(v) == w;
        if !inner {
            plain(out);
            return;
        }
        let args = self.word.op_args(op);
        match self.word.op_kind(op) {
            OpKind::Add => {
                skip.push(op);
                for a in args {
                    self.collect(rd, w, a, neg, shift, out, skip);
                }
            }
            OpKind::Sub if args.len() == 2 => {
                skip.push(op);
                self.collect(rd, w, args[0], neg, shift, out, skip);
                self.collect(rd, w, args[1], !neg, shift, out, skip);
            }
            OpKind::Neg if args.len() == 1 => {
                skip.push(op);
                self.collect(rd, w, args[0], !neg, shift, out, skip);
            }
            OpKind::Mul if args.len() == 2 => {
                skip.push(op);
                out.push(Term {
                    neg,
                    shift,
                    leaf: Leaf::Product(op, args[0], args[1]),
                });
            }
            OpKind::Shl => match self.const_shift(op) {
                Some(k) => {
                    skip.push(op);
                    // A shift of `w` or more leaves nothing: the addend is 0.
                    if let Some(s) = shift.checked_add(k).filter(|s| *s < w) {
                        self.collect(rd, w, args[0], neg, s, out, skip);
                    }
                }
                None => plain(out),
            },
            OpKind::Zext | OpKind::Sext if args.len() == 1 => {
                let x = args[0];
                let ext = if self.word.op_kind(op) == OpKind::Zext {
                    Ext::Zero
                } else {
                    Ext::Sign
                };
                if self.word.value_width(x) < w {
                    skip.push(op);
                    out.push(Term {
                        neg,
                        shift,
                        leaf: Leaf::Plain(x, ext),
                    });
                } else {
                    plain(out);
                }
            }
            _ => plain(out),
        }
    }

    /// Finds the trees of a module body: `trees` gets the root of each tree that is worth one,
    /// and `tree_skip` the ops inside it, whose values are never made.
    pub(crate) fn plan_trees(&mut self, wm: WModuleId, body: &[OpId]) {
        self.trees.clear();
        self.tree_skip.clear();
        let mut rd = Readers {
            list: BTreeMap::new(),
        };
        // Every op of the module reads: the outputs are not in `body`.
        for op in self.word.ops_of(wm) {
            for a in self.word.op_args(op) {
                rd.list.entry(a).or_default().push(op);
            }
        }
        let mut seen: BTreeSet<OpId> = BTreeSet::new();
        for &root in body {
            if !matches!(
                self.word.op_kind(root),
                OpKind::Add | OpKind::Sub | OpKind::Neg
            ) {
                continue;
            }
            let Some(res) = self.word.op_results(root).next() else {
                continue;
            };
            let res = ValueId::new(res);
            if self.absorbed(&rd, res) || seen.contains(&root) {
                continue;
            }
            let w = self.word.value_width(res);
            let args = self.word.op_args(root);
            let (mut terms, mut skip) = (Vec::new(), Vec::new());
            match self.word.op_kind(root) {
                OpKind::Add => {
                    for a in args {
                        self.collect(&rd, w, a, false, 0, &mut terms, &mut skip);
                    }
                }
                OpKind::Sub if args.len() == 2 => {
                    self.collect(&rd, w, args[0], false, 0, &mut terms, &mut skip);
                    self.collect(&rd, w, args[1], true, 0, &mut terms, &mut skip);
                }
                OpKind::Neg if args.len() == 1 => {
                    self.collect(&rd, w, args[0], true, 0, &mut terms, &mut skip);
                }
                _ => continue,
            }
            let product = terms.iter().any(|t| matches!(t.leaf, Leaf::Product(..)));
            if (terms.len() < 3 || self.trees_mode == Trees::WithProducts) && !product {
                continue;
            }
            // A tree of plain addends that the proof of the golden side did not prove stays the
            // chained adders it would be without trees; the others in it are not roots.
            if !product && self.chain_roots.contains(&root) {
                continue;
            }
            // The proof reads sums of at most 127 bits: a wider tree is never one on the golden
            // side, so it does not cost a second lowering.
            if !product && self.log_trees && w > 127 {
                continue;
            }
            seen.insert(root);
            self.tree_skip.extend(skip);
            self.trees.insert(root, Tree { terms });
        }
    }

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

    /// The operand literals of each addend of a tree, in the order of the sum: lowered before the
    /// region of the tree opens, so that the region holds only the gates of the tree.
    fn tree_operands(
        &mut self,
        md: &mut ModState,
        tree: &Tree,
        leaves: &mut BTreeMap<ValueId, Vec<Lit>>,
    ) -> R<Vec<Operands>> {
        let mut out = Vec::with_capacity(tree.terms.len());
        for t in &tree.terms {
            match t.leaf {
                Leaf::Plain(x, _) => {
                    let lits = self.operand(md, x)?;
                    if self.log_trees {
                        leaves.insert(x, lits.clone());
                    }
                    out.push(Operands::Plain(lits));
                }
                Leaf::Product(_, a, b) => {
                    let la = self.operand(md, a)?;
                    let lb = self.operand(md, b)?;
                    out.push(Operands::Product(la, lb));
                }
            }
        }
        Ok(out)
    }

    /// The root of a tree: all the rows in one matrix, the counter tree in the `Sum` region of the
    /// tree and one adder after it, an `Add` region inside the `Sum` region.
    pub(crate) fn lower_tree(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let Some(tree) = self.trees.get(&op).cloned() else {
            return Err(sc_api::diag::Diagnostic::new(
                crate::codes::SYN0101,
                format!("{op} is no root of an addend tree"),
            ));
        };
        let w = self
            .word
            .op_results(op)
            .next()
            .map_or(0, |v| self.word.value_width(ValueId::new(v))) as usize;
        let m = md.b;
        // The operand literals of a logged tree, by value, for the spec of its proof.
        let mut leaves: BTreeMap<ValueId, Vec<Lit>> = BTreeMap::new();
        let operands = self.tree_operands(md, &tree, &mut leaves)?;
        let product = tree
            .terms
            .iter()
            .any(|t| matches!(t.leaf, Leaf::Product(..)));
        if self.log_trees {
            // The golden side makes no region: the same rows, one adder.
            let (mat, ..) = self.build_tree(m, w, &tree, &operands, dp)?;
            return self.sum_logged_tree(m, mat, dp, op, w, (leaves, product));
        }
        self.tree_region(m, w, dp, &tree, &operands)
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
