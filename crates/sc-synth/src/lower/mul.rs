//! `mul`, and the counter tree that `mul` and `add` of three or more operands share.
//!
//! Every row of a sum is a list of bits at known weights, so the operands of a sum are kept as
//! a [`Matrix`]: one column per weight, `width` columns, everything at or above `2^width`
//! dropped. A bit that is the constant 0 is not kept, and the constant 1 bits are added up in
//! one integer that is placed in the columns at the end. The matrix is reduced to two rows by a
//! Dadda tree of full adders (3:2 counters) and half adders (2:2 counters) (Dadda 1965), and the
//! two rows go to the Brent-Kung adder of [`arith`](super::arith).
//!
//! A stage of the tree reduces every column to the next height of the series 2, 3, 4, 6, 9, 13,
//! ... (each is the floor of 1.5 times the one before) that is below the tallest column. The
//! carries of a stage enter the next column of the same stage but are not themselves counted
//! again in that stage. The bits that a stage takes are the oldest of the column, so the
//! sums and carries of a stage meet in the next one.
//!
//! The form of a product is read from flags of the Word terms ([`ProductForm`]), never from
//! the literals: the extension of the factors (the `ext` of a `macc` term, or the `sext` and
//! `zext` ops that define the factors of a lone `mul`) and whether a factor is a `word.const`
//! (or a `sext` or `zext` of one). `mul` has three forms:
//!
//! - a factor that is a constant: canonical signed digits (Reitwiesner 1960; Avizienis 1961), so
//!   that a constant `c` is a sum of `+-(x << k)` with no two adjacent digits. A power of two is
//!   a shift (Bernstein 1986). `lower` builds every such product as the counter tree over the
//!   digits and makes no choice; the pass `expand_mul` takes a shift, a `neg` or one adder for up
//!   to two digits;
//! - both factors are stated sign extensions of narrower values: the Baugh-Wooley array (Baugh
//!   and Wooley 1973) on the `n` and `k` low bits, the sign bits being the top bit of each. The
//!   sign bit rows are complemented and a constant makes up the difference, so every row is
//!   added and none is subtracted. The product is `n + k` bits wide and the bits above are
//!   copies of the top one, at most `width` columns being made;
//! - otherwise the unsigned array of the `width`-bit operands, with only the columns below
//!   `width`.

#![allow(
    clippy::many_single_char_names,
    reason = "literals read best as a, b, c, p, x"
)]

use craft_bit::{BModuleId, Lit};
use craft_core::id::DpRegionId;
use craft_db::{Addend, Ext, Role};
use craft_word::{Ext as WExt, OpId, OpKind, ValueId};

use super::casts::CastFault;

use super::arith::SumBuilt;
use super::{Lowerer, ModState, R};

/// The bits of a sum, by weight.
pub(crate) struct Matrix {
    cols: Vec<Vec<Lit>>,
    /// The sum of the constant 1 bits, modulo `2^width`, least significant bit first.
    konst: Vec<bool>,
    /// Fault of the tests: a borrow in the constant row is not made.
    pub(crate) sub_pow_noop: bool,
    /// The placement of a plan of the record `tree_arrival` ([`Matrix::structural`]): every bit
    /// a row places is a bit of its column, a constant literal too, so the heights depend only
    /// on the rows and never on the values of their literals.
    structural: bool,
}

impl Matrix {
    /// An empty matrix of `width` columns.
    pub(crate) fn new(width: usize) -> Matrix {
        Matrix {
            cols: vec![Vec::new(); width],
            konst: vec![false; width],
            sub_pow_noop: false,
            structural: false,
        }
    }

    /// An empty matrix of `width` columns for the plan of a counter tree: the rows are placed as
    /// [`Matrix::new`] places them, except that no bit is folded by its value (a constant 0 or
    /// 1 literal stays a bit of its column, a subtracted one its complement and a borrow), so the
    /// column heights are a function of the rows alone. The constant row then holds only what
    /// the rules add (the borrows of subtracted bits, with the sign corrections they make). The
    /// pass `tree_arrival` plans and builds on it and the golden side of `synth.check` replays
    /// the plan on it, so a literal that became a constant on one side only does not move the
    /// numbering of the plan. The lowering never uses it.
    pub(crate) fn structural(width: usize) -> Matrix {
        Matrix {
            structural: true,
            ..Matrix::new(width)
        }
    }

    /// The number of columns.
    pub(crate) fn width(&self) -> usize {
        self.cols.len()
    }

    /// Adds `2^col` to the constant. A carry past the top column is dropped.
    fn add_const(&mut self, col: usize) {
        let mut c = col;
        while c < self.konst.len() {
            if !self.konst[c] {
                self.konst[c] = true;
                return;
            }
            self.konst[c] = false;
            c += 1;
        }
    }

    /// Subtracts `2^col` from the constant, modulo `2^width`.
    pub(crate) fn sub_pow(&mut self, col: usize) {
        if self.sub_pow_noop {
            return;
        }
        let mut c = col;
        while c < self.konst.len() {
            if self.konst[c] {
                self.konst[c] = false;
                return;
            }
            self.konst[c] = true;
            c += 1;
        }
    }

    /// Adds the bit `l` at weight `2^col`, or, with `neg`, subtracts it: `-l 2^col` is
    /// `!l 2^col - 2^col`, a complemented bit and a borrow in the constant. A constant bit
    /// goes straight into the constant.
    pub(crate) fn put(&mut self, col: usize, l: Lit, neg: bool) {
        if col >= self.cols.len() {
            return;
        }
        if !neg {
            self.push(col, l);
        } else if self.structural {
            self.cols[col].push(l.not());
            self.sub_pow(col);
        } else if l == Lit::TRUE {
            self.sub_pow(col);
        } else if l != Lit::FALSE {
            self.cols[col].push(l.not());
            self.sub_pow(col);
        }
    }

    /// Adds the bit `l` at weight `2^col`. The constant 0 and a column past the top are
    /// dropped; the constant 1 joins the constant.
    pub(crate) fn push(&mut self, col: usize, l: Lit) {
        if col >= self.cols.len() {
            return;
        }
        if self.structural {
            self.cols[col].push(l);
            return;
        }
        if l == Lit::FALSE {
            return;
        }
        if l == Lit::TRUE {
            self.add_const(col);
        } else {
            self.cols[col].push(l);
        }
    }

    /// The columns with the constant placed: the constant 1 at the end of every column whose
    /// bit of the constant is set (the first step of the sum of a matrix, the only way a constant
    /// enters a column).
    pub(crate) fn into_columns(self) -> Vec<Vec<Lit>> {
        let Matrix {
            mut cols, konst, ..
        } = self;
        for (c, k) in cols.iter_mut().zip(konst) {
            if k {
                c.push(Lit::TRUE);
            }
        }
        cols
    }
}

/// The rows of one addend of a sum, as the record of its `Sum` region states them
/// ([`craft_db::Addend`]): the one description that the lowering places and that the pass
/// `tree_arrival` reads back from the record and the role literals of a region.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Rows<'a> {
    /// The bits of one operand, bit `i` at column `i`; with `sign` the top bit weighs
    /// `-2^(n-1)` (a sign extension), a borrow in the constant.
    Plain {
        /// The bits.
        lits: &'a [Lit],
        /// The top bit weighs negative.
        sign: bool,
    },
    /// The partial products of two factors of the width of the matrix: the Baugh-Wooley array
    /// on their `n` and `k` low bits with `signed`, else the unsigned array.
    Product {
        /// The first factor.
        a: &'a [Lit],
        /// The second factor.
        b: &'a [Lit],
        /// Both factors are sign extensions of their `n` and `k` low bits.
        signed: Option<(usize, usize)>,
    },
    /// The shifted copies of `x` at the canonical signed digits of the constant `c`.
    Constant {
        /// The other factor.
        x: &'a [Lit],
        /// The constant, least significant bit first.
        c: &'a [bool],
    },
}

/// The faults of the tests of [`place_rows`] (`lower.macc_baugh_wooley_sign_positive`,
/// `lower.macc_csd_sign_flipped`).
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct RowFaults {
    /// The sign bits of a Baugh-Wooley array keep a positive weight.
    pub(crate) sign_positive: bool,
    /// Every digit of a constant has the wrong sign.
    pub(crate) csd_flipped: bool,
}

/// Places the rows of one addend into `mat`, shifted left by `shift` and, with `neg`,
/// subtracted; `and` makes a partial product (it folds and hashes as its caller does). The bits
/// go into the columns in the order the page "Multiplier architecture" fixes: the operand bits
/// upward, the partial products by `i` then `j`, the copies by digit then bit.
///
/// # Errors
/// The first error of `and`.
pub(crate) fn place_rows<E>(
    mat: &mut Matrix,
    rows: &Rows<'_>,
    (neg, shift): (bool, usize),
    faults: RowFaults,
    and: &mut dyn FnMut(Lit, Lit) -> Result<Lit, E>,
) -> Result<(), E> {
    let w = mat.width();
    match *rows {
        Rows::Plain { lits, sign } => {
            let n = lits.len();
            for (i, l) in lits.iter().enumerate() {
                mat.put(i + shift, *l, neg ^ (sign && i + 1 == n));
            }
        }
        Rows::Product {
            a,
            b,
            signed: Some((n, k)),
        } => {
            for (i, x) in a.iter().enumerate().take(n) {
                for (j, y) in b.iter().enumerate().take(k) {
                    let col = i + j + shift;
                    if col >= w {
                        continue;
                    }
                    let pp = and(*x, *y)?;
                    let sign_row = (i == n - 1) != (j == k - 1);
                    mat.put(col, pp, neg ^ (sign_row && !faults.sign_positive));
                }
            }
        }
        Rows::Product { a, b, signed: None } => {
            for (i, x) in a.iter().enumerate() {
                for (j, y) in b.iter().enumerate() {
                    let col = i + j + shift;
                    if col >= w {
                        break;
                    }
                    let pp = and(*x, *y)?;
                    mat.put(col, pp, neg);
                }
            }
        }
        Rows::Constant { x, c } => {
            for (d, negative) in csd(c) {
                for (i, l) in x.iter().enumerate() {
                    mat.put(i + d + shift, *l, neg ^ negative ^ faults.csd_flipped);
                }
            }
        }
    }
    Ok(())
}

/// The digits of the canonical signed form of the unsigned number `bits` (least significant
/// bit first): `(position, negative)` for each non-zero digit, no two adjacent, and the digits
/// at or above `bits.len()` dropped.
pub(crate) fn csd(bits: &[bool]) -> Vec<(usize, bool)> {
    let mut digits = Vec::new();
    let mut carry = false;
    for i in 0..bits.len() {
        let t = u8::from(bits[i]) + u8::from(carry);
        let next = bits.get(i + 1).copied().unwrap_or(false);
        match t {
            0 => carry = false,
            2 => carry = true,
            _ => {
                if next {
                    digits.push((i, true));
                    carry = true;
                } else {
                    digits.push((i, false));
                    carry = false;
                }
            }
        }
    }
    digits
}

/// The form of one product, read from the flags of its Word terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProductForm {
    /// One factor is a `word.const`: its value at the width of the product, least significant
    /// bit first. `b` tells which factor it is (the second, else the first). Canonical signed
    /// digits.
    Constant {
        /// The constant is the second factor.
        b: bool,
        /// The value.
        bits: Vec<bool>,
    },
    /// Both factors are stated sign extensions, of `n` and `k` bits: Baugh-Wooley rows.
    Signed {
        /// The bits of the first factor.
        n: usize,
        /// The bits of the second factor.
        k: usize,
    },
    /// Every other product: the unsigned AND rows.
    Unsigned,
}

/// What the Word IR states about one factor of a product.
enum Factor {
    /// A `word.const`: its value at the width of the product.
    Const(Vec<bool>),
    /// A sign extension of the low `n` bits.
    Sign(usize),
    /// Nothing: a zero extension or a full width value.
    Other,
}

/// The index of a bit in a role: bit numbers are `u32`.
fn bit(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// The sum of a product `a * b` as the one addend of its `Sum` region, the way a tree records
/// a product: `FuseA(0, i)` for the first `wa` bits of `a`, `FuseB(0, i)` for the first `wb` bits
/// of `b`, signed when both are sign extensions (the Baugh-Wooley rows), constant when `b` is
/// the constant of a product by canonical signed digits.
fn product_built(
    sum: Vec<Lit>,
    (a, wa): (&[Lit], usize),
    (b, wb): (&[Lit], usize),
    signed: bool,
    constant: bool,
) -> SumBuilt {
    let mut roles: Vec<(Role, Lit)> = Vec::with_capacity(wa + wb);
    roles.extend(
        a.iter()
            .take(wa)
            .enumerate()
            .map(|(i, l)| (Role::FuseA(0, bit(i)), *l)),
    );
    roles.extend(
        b.iter()
            .take(wb)
            .enumerate()
            .map(|(i, l)| (Role::FuseB(0, bit(i)), *l)),
    );
    SumBuilt {
        sum,
        roles,
        addends: vec![Addend {
            neg: false,
            product: true,
            ext: Ext::None,
            width_a: u32::try_from(wa).unwrap_or(u32::MAX),
            width_b: u32::try_from(wb).unwrap_or(u32::MAX),
            signed_a: signed,
            signed_b: signed,
            shift: 0,
            constant,
        }],
    }
}

impl Lowerer<'_> {
    /// The value of `v` at its own width when it is a `word.const`, or a `sext` or `zext` of
    /// one (`canonicalize` folds these, so the form does not depend on it having run).
    fn const_value(&self, v: ValueId) -> Option<Vec<bool>> {
        let op = self.word.value_op(v);
        let width = self.word.value_width(v) as usize;
        match self.word.op_kind(op) {
            OpKind::Const => {
                let c = self.word.const_bits(op);
                Some((0..width).map(|i| c.bit(bit(i))).collect())
            }
            kind @ (OpKind::Sext | OpKind::Zext) => {
                let mut inner = self.const_value(*self.word.op_args(op).first()?)?;
                let fill = kind == OpKind::Sext && inner.last().copied().unwrap_or(false);
                inner.resize(width, fill);
                Some(inner)
            }
            _ => None,
        }
    }

    /// What the Word IR states about the factor `v` of a product of width `w`: a `word.const`
    /// (the op), the extension of a factor narrower than `w` (`ext`, the extension of the
    /// `macc` term), or the extension op that defines a factor of width `w` (`sext`, `zext`).
    fn factor(&self, v: ValueId, ext: WExt, w: usize) -> Factor {
        let op = self.word.value_op(v);
        let width = self.word.value_width(v) as usize;
        let kind = self.word.op_kind(op);
        if self.cast_fault != CastFault::ProductConstIgnored
            && let Some(mut bits) = self.const_value(v)
        {
            let fill = ext == WExt::Sext && bits.last().copied().unwrap_or(false);
            bits.resize(w, fill);
            return Factor::Const(bits);
        }
        let signed = if width < w {
            ext == WExt::Sext
        } else {
            kind == OpKind::Sext
        };
        let n = if width < w {
            width
        } else {
            self.word
                .op_args(op)
                .first()
                .map_or(w, |x| self.word.value_width(*x) as usize)
        };
        // Fault of the tests: a sign extension is read as a zero extension.
        if signed && n < w && self.cast_fault != CastFault::ProductExtIgnored {
            Factor::Sign(n)
        } else {
            Factor::Other
        }
    }

    /// The form of the product `a * b` of width `w`, from the flags of the terms: a constant
    /// factor (the second first), else two sign extensions, else the unsigned rows. `ext` is the
    /// extension of the `macc` term, [`WExt::None`] for a lone `mul`.
    pub(crate) fn product_form(
        &self,
        (a, b): (ValueId, ValueId),
        ext: WExt,
        w: usize,
    ) -> ProductForm {
        match (self.factor(a, ext, w), self.factor(b, ext, w)) {
            (_, Factor::Const(bits)) => ProductForm::Constant { b: true, bits },
            (Factor::Const(bits), _) => ProductForm::Constant { b: false, bits },
            (Factor::Sign(n), Factor::Sign(k)) => ProductForm::Signed { n, k },
            _ => ProductForm::Unsigned,
        }
    }

    /// A full adder: the sum and the carry of `a + b + c`.
    pub(super) fn full_adder(
        &mut self,
        m: BModuleId,
        a: Lit,
        b: Lit,
        c: Lit,
        dp: Option<DpRegionId>,
    ) -> R<(Lit, Lit)> {
        if c == Lit::FALSE {
            return self.half_adder(m, a, b, dp);
        }
        if c == Lit::TRUE {
            let t = self.xor(m, a, b, dp)?;
            let carry = self.or(m, a, b, dp)?;
            return Ok((t.not(), carry));
        }
        let t = self.xor(m, a, b, dp)?;
        let sum = self.xor(m, t, c, dp)?;
        let g = self.and(m, a, b, dp)?;
        let p = self.and(m, t, c, dp)?;
        let carry = self.or(m, g, p, dp)?;
        Ok((sum, carry))
    }

    /// A half adder: the sum and the carry of `a + b`.
    pub(super) fn half_adder(
        &mut self,
        m: BModuleId,
        a: Lit,
        b: Lit,
        dp: Option<DpRegionId>,
    ) -> R<(Lit, Lit)> {
        Ok((self.xor(m, a, b, dp)?, self.and(m, a, b, dp)?))
    }

    /// The `width` low bits of the sum of the matrix: the constant is placed, the tree of the
    /// table reduces the columns to two rows, and the adder of the table adds them.
    pub(crate) fn sum_matrix(
        &mut self,
        m: BModuleId,
        mat: Matrix,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        self.sum_columns(m, mat.into_columns(), dp)
    }

    /// [`Lowerer::sum_matrix`] of the columns of a matrix with its constant placed
    /// ([`Matrix::into_columns`]).
    pub(crate) fn sum_columns(
        &mut self,
        m: BModuleId,
        cols: Vec<Vec<Lit>>,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let cols = self.reduce_columns(m, cols, dp)?;
        let row = |k: usize| -> Vec<Lit> {
            cols.iter()
                .map(|c| c.get(k).copied().unwrap_or(Lit::FALSE))
                .collect()
        };
        let (a, b) = (row(0), row(1));
        self.note_rows(&a, &b);
        self.adder(m, &a, &b, Lit::FALSE, dp)
    }

    /// `add` of three or more operands (or one): all the bits in one matrix.
    pub(crate) fn lower_add_n(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let mut ops = Vec::with_capacity(args.len());
        for a in &args {
            ops.push(self.operand(md, *a)?);
        }
        if ops.len() == 1 {
            return Ok(ops.remove(0));
        }
        if self.log_trees {
            // The golden side: a sum that is no planned tree (chained, or too short once its
            // shifts are collected) has no log and no proof, so it must not share the counter
            // tree of the flow. It is a fold of two-operand adders.
            let mut acc = ops.remove(0);
            for o in &ops {
                acc = self.adder(md.b, &acc, o, Lit::FALSE, dp)?;
            }
            return Ok(acc);
        }
        let w = ops[0].len();
        self.in_sum_region(md.b, w, dp, |lw, tag| {
            let mut mat = Matrix::new(w);
            for o in &ops {
                let rows = Rows::Plain {
                    lits: o,
                    sign: false,
                };
                place_rows(
                    &mut mat,
                    &rows,
                    (false, 0),
                    RowFaults::default(),
                    &mut |x, y| lw.and(md.b, x, y, tag),
                )?;
            }
            let sum = lw.sum_matrix(md.b, mat, tag)?;
            // Every operand is one plain addend.
            let mut built = SumBuilt::plain(sum);
            for (k, o) in ops.iter().enumerate() {
                built.roles.extend(
                    o.iter()
                        .enumerate()
                        .map(|(i, l)| (Role::FuseA(bit(k), bit(i)), *l)),
                );
                built.addends.push(Addend {
                    neg: false,
                    product: false,
                    ext: Ext::None,
                    width_a: u32::try_from(o.len()).unwrap_or(u32::MAX),
                    width_b: 0,
                    signed_a: false,
                    signed_b: false,
                    shift: 0,
                    constant: false,
                });
            }
            Ok(built)
        })
    }

    /// `mul`.
    pub(crate) fn lower_mul(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let a = self.operand(md, args[0])?;
        let b = self.operand(md, args[1])?;
        let form = self.product_form((args[0], args[1]), WExt::None, a.len());
        self.mul_lits(md.b, (&a, &b), &form, dp)
    }

    /// The low `a.len()` bits of the product of two operands of equal width, in the `form` that
    /// the flags of the terms gave: the constant form, the Baugh-Wooley rows of two sign
    /// extensions or the unsigned AND rows, then the counter tree and the adder of the table.
    pub(crate) fn mul_lits(
        &mut self,
        m: BModuleId,
        (a, b): (&[Lit], &[Lit]),
        form: &ProductForm,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let w = a.len();
        match form {
            ProductForm::Constant { b: true, bits } => return self.mul_const(m, a, bits, dp),
            ProductForm::Constant { bits, .. } => return self.mul_const(m, b, bits, dp),
            ProductForm::Signed { n, k } => return self.mul_signed(m, a, b, (*n, *k), dp),
            ProductForm::Unsigned => {}
        }
        self.in_sum_region(m, w, dp, |lw, tag| {
            let mut mat = Matrix::new(w);
            let rows = Rows::Product { a, b, signed: None };
            place_rows(
                &mut mat,
                &rows,
                (false, 0),
                RowFaults::default(),
                &mut |x, y| lw.and(m, x, y, tag),
            )?;
            let sum = lw.sum_matrix(m, mat, tag)?;
            Ok(product_built(sum, (a, w), (b, w), false, false))
        })
    }

    /// The product of two sign extensions: `a` is the sign extension of its `n` low bits, `b`
    /// of its `k` low bits. The Baugh-Wooley rows are the products `a_i b_j`, with the ones
    /// that have exactly one sign bit complemented; the constant `2^(k-1) + 2^(n-1) +
    /// 2^(n+k-1)` makes up for it, modulo `2^(n+k)`. The product has `n + k` bits.
    fn mul_signed(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        b: &[Lit],
        (n, k): (usize, usize),
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let w = a.len();
        let cols = w.min(n + k);
        let mut out = self.in_sum_region(m, cols, dp, |lw, tag| {
            // The sign rows are complemented bits and borrows in the constant, which is
            // `2^(k-1) + 2^(n-1) + 2^(n+k-1)` modulo `2^(n+k)`: the constant of Baugh and Wooley.
            let mut mat = Matrix::new(cols);
            let rows = Rows::Product {
                a,
                b,
                signed: Some((n, k)),
            };
            place_rows(
                &mut mat,
                &rows,
                (false, 0),
                RowFaults::default(),
                &mut |x, y| lw.and(m, x, y, tag),
            )?;
            let sum = lw.sum_matrix(m, mat, tag)?;
            Ok(product_built(sum, (a, n), (b, k), true, false))
        })?;
        let sign = out[cols - 1];
        out.resize(w, sign);
        Ok(out)
    }

    /// `x * c` for the constant `c`: the counter tree over the canonical signed digits of `c`,
    /// one form for every constant. The pass `expand_mul` takes a product of up to two digits out
    /// of the tree.
    fn mul_const(
        &mut self,
        m: BModuleId,
        x: &[Lit],
        c: &[bool],
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let w = x.len();
        self.in_sum_region(m, w, dp, |lw, tag| {
            // A subtracted copy is its complemented bits and borrows in the constant: the same
            // matrix as `~(x << k) + 1`.
            let mut mat = Matrix::new(w);
            let rows = Rows::Constant { x, c };
            place_rows(
                &mut mat,
                &rows,
                (false, 0),
                RowFaults::default(),
                &mut |p, q| lw.and(m, p, q, tag),
            )?;
            let sum = lw.sum_matrix(m, mat, tag)?;
            // The constant is the boundary signals of the factor `b`.
            let bits: Vec<Lit> = c
                .iter()
                .map(|v| if *v { Lit::TRUE } else { Lit::FALSE })
                .collect();
            Ok(product_built(sum, (x, w), (&bits, w), false, true))
        })
    }
}

/// A form of a product by a constant that is Word ops of the shift, `add`, `sub` and `neg`,
/// not the counter tree. The shifts are the positions of the canonical signed digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConstForm {
    /// `x << k`: the constant is the one digit `+2^k`.
    Shift(usize),
    /// `-(x << k)`: the one digit `-2^k`.
    Neg(usize),
    /// `(x << k1) + (x << k2)`: two digits `+2^k1 +2^k2`.
    Add(usize, usize),
    /// `(x << k1) - (x << k2)`: the digits `+2^k1 -2^k2`.
    Sub(usize, usize),
}

impl ConstForm {
    /// The form of the Word ops that the digits of a constant give, `None` for no digit, for
    /// three or more and for two negative ones: those are the tree only.
    #[must_use]
    pub fn of_digits(digits: &[(usize, bool)]) -> Option<ConstForm> {
        match digits {
            [(k, false)] => Some(ConstForm::Shift(*k)),
            [(k, true)] => Some(ConstForm::Neg(*k)),
            [(k1, false), (k2, false)] => Some(ConstForm::Add(*k1, *k2)),
            [(k1, false), (k2, true)] | [(k2, true), (k1, false)] => Some(ConstForm::Sub(*k1, *k2)),
            _ => None,
        }
    }
}

/// The canonical signed digits of the unsigned constant `bits`: `(position, negative)`.
#[must_use]
pub fn const_digits(bits: &[bool]) -> Vec<(usize, bool)> {
    csd(bits)
}

#[cfg(test)]
mod tests {
    use super::csd;

    fn value(digits: &[(usize, bool)]) -> i128 {
        digits
            .iter()
            .map(|(k, neg)| if *neg { -(1i128 << k) } else { 1i128 << k })
            .sum()
    }

    #[test]
    fn csd_is_non_adjacent_and_exact_modulo_the_width() {
        for w in 1..=10usize {
            for c in 0..(1u32 << w) {
                let bits: Vec<bool> = (0..w).map(|i| c >> i & 1 == 1).collect();
                let d = csd(&bits);
                let modulus = 1i128 << w;
                assert_eq!(
                    value(&d).rem_euclid(modulus),
                    i128::from(c),
                    "{c:#b} at {w} bits"
                );
                for pair in d.windows(2) {
                    assert!(pair[1].0 > pair[0].0 + 1, "adjacent digits in {c:#b}");
                }
                let popcount = c.count_ones() as usize;
                assert!(d.len() <= popcount, "{c:#b}: {d:?}");
            }
        }
        // 7 is 8 - 1.
        let d = csd(&[true, true, true, false, false]);
        assert_eq!(d, [(0, true), (3, false)]);
    }
}
