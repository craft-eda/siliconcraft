//! Increment, decrement and negation as a prefix scan and an xor.
//!
//! `x + 1` is `y_i = x_i ^ AND_{j<i} x_j`, `x - 1` is `y_i = x_i ^ AND_{j<i} !x_j` and `-x` is
//! `y_i = x_i ^ OR_{j<i} x_j` (Warren, "Hacker's Delight", ch. 2). The scan is the carry of a
//! prefix adder whose generate and propagate are constants or the bit itself, so it is built
//! by the one builder [`Prefix`] over the graph of the adders, with [`Leaf::Gp`] leaves: the AND
//! scan is a carry-in of 1 and `(g, p) = (0, x_j)`, the OR scan is `(x_j, 1)`. The graph is
//! the Brent-Kung graph of the adder of the lowering. The region and its roles are those of
//! the adder form (`x + 0 + 1`, `x + 1...1 + 0`, `0 + !x + 1`), so marks, records and
//! `synth.datapath` see the same region.

use sc_bit::{BModuleId, Lit};
use sc_core::id::DpRegionId;
use sc_db::{ArithKind, Role};
use sc_word::{OpId, OpKind, ValueId};

use super::{Lowerer, ModState, R};
use crate::prefix::{GateSink, Leaf, Prefix, PrefixGraph};

/// A fault of the scan lowering that the tests inject to see them fail.
#[doc(hidden)]
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum ScanFault {
    /// None.
    #[default]
    None,
    /// The AND scans use the OR operator.
    WrongOperator,
    /// The sum is an `or` of the bit and the scan.
    WrongXor,
}

/// The scan an op is.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Form {
    Inc,
    Dec,
    Neg,
}

struct Site<'l, 'a> {
    lw: &'l mut Lowerer<'a>,
    m: BModuleId,
    dp: Option<DpRegionId>,
}

impl GateSink for Site<'_, '_> {
    type Error = sc_api::diag::Diagnostic;
    fn and(&mut self, a: Lit, b: Lit) -> R<Lit> {
        self.lw.and(self.m, a, b, self.dp)
    }
    fn or(&mut self, a: Lit, b: Lit) -> R<Lit> {
        self.lw.or(self.m, a, b, self.dp)
    }
    fn xor(&mut self, a: Lit, b: Lit) -> R<Lit> {
        self.lw.xor(self.m, a, b, self.dp)
    }
}

/// What a constant operand is.
#[derive(Copy, Clone, PartialEq, Eq)]
enum K {
    Other,
    One,
    Ones,
    Zero,
}

impl Lowerer<'_> {
    fn const_class(&self, v: ValueId) -> K {
        let op = self.word.value_op(v);
        if self.word.op_kind(op) != OpKind::Const {
            return K::Other;
        }
        let b = self.word.const_bits(op);
        let w = b.width();
        if w == 0 {
            return K::Other;
        }
        if (0..w).all(|i| !b.bit(i)) {
            return K::Zero;
        }
        if (0..w).all(|i| b.bit(i)) {
            return if w == 1 { K::One } else { K::Ones };
        }
        if b.bit(0) && (1..w).all(|i| !b.bit(i)) {
            K::One
        } else {
            K::Other
        }
    }

    fn scan_form(&self, op: OpId, kind: OpKind) -> Option<(Form, ValueId)> {
        let args = self.word.op_args(op);
        match kind {
            OpKind::Neg => Some((Form::Neg, args[0])),
            OpKind::Sub if args.len() == 2 => match self.const_class(args[1]) {
                K::One => Some((Form::Dec, args[0])),
                K::Ones => Some((Form::Inc, args[0])),
                _ if self.const_class(args[0]) == K::Zero => Some((Form::Neg, args[1])),
                _ => None,
            },
            OpKind::Add if args.len() == 2 => {
                for (a, b) in [(args[0], args[1]), (args[1], args[0])] {
                    match self.const_class(b) {
                        K::One => return Some((Form::Inc, a)),
                        K::Ones => return Some((Form::Dec, a)),
                        _ => {}
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// The result of `op` as a scan, when it is an increment, a decrement or a negation.
    pub(crate) fn lower_scan_op(
        &mut self,
        md: &mut ModState,
        op: OpId,
        kind: OpKind,
    ) -> R<Option<Vec<Lit>>> {
        let Some((form, x)) = self.scan_form(op, kind) else {
            return Ok(None);
        };
        let xs = self.operand(md, x)?;
        let w = xs.len();
        if w == 0 {
            return Ok(None);
        }
        let dp = self.word.op_dp_region(op);
        let m = md.b;
        let open = self.open_arith(ArithKind::Add, m, w, dp);
        let tag = open.map_or(dp, |(id, _)| Some(id));
        // The carry into bit i reads the bits below it only: w - 1 leaves, and for the AND scans
        // the carry-in of 1 below them.
        let fault = self.scan_fault;
        let (leaves, off): (Vec<Leaf>, usize) =
            match form {
                Form::Inc | Form::Dec if fault == ScanFault::WrongOperator => (
                    xs.iter()
                        .take(w - 1)
                        .map(|b| Leaf::Gp(*b, Lit::TRUE))
                        .collect(),
                    0,
                ),
                Form::Inc | Form::Dec => {
                    let mut v = vec![Leaf::Cin(Lit::TRUE)];
                    v.extend(xs.iter().take(w - 1).map(|b| {
                        Leaf::Gp(Lit::FALSE, if form == Form::Inc { *b } else { b.not() })
                    }));
                    (v, 1)
                }
                Form::Neg => (
                    xs.iter()
                        .take(w - 1)
                        .map(|b| Leaf::Gp(*b, Lit::TRUE))
                        .collect(),
                    0,
                ),
            };
        let carries = if leaves.is_empty() {
            vec![Lit::FALSE; w]
        } else {
            let graph = PrefixGraph::brent_kung(leaves.len());
            let mut pre = Prefix::new(leaves, graph);
            pre.scan_into(
                &mut Site {
                    lw: self,
                    m,
                    dp: tag,
                },
                w,
                off,
            )?
        };
        let mut sum = Vec::with_capacity(w);
        for (b, c) in xs.iter().zip(&carries) {
            sum.push(if fault == ScanFault::WrongXor {
                self.or(m, *b, *c, tag)?
            } else {
                self.xor(m, *b, *c, tag)?
            });
        }
        if open.is_some() {
            let (a, bb, cin): (Vec<Lit>, Vec<Lit>, Lit) = match form {
                Form::Inc => (xs.clone(), vec![Lit::FALSE; w], Lit::TRUE),
                Form::Dec => (xs.clone(), vec![Lit::TRUE; w], Lit::FALSE),
                Form::Neg => (
                    vec![Lit::FALSE; w],
                    xs.iter().map(|l| l.not()).collect(),
                    Lit::TRUE,
                ),
            };
            let mut roles: Vec<(Role, Lit)> = Vec::new();
            for (i, ((p, q), s)) in a.iter().zip(&bb).zip(&sum).enumerate() {
                let bit = u32::try_from(i).unwrap_or(u32::MAX);
                roles.push((Role::A(bit), *p));
                roles.push((Role::B(bit), *q));
                roles.push((Role::Sum(bit), *s));
            }
            roles.push((Role::Cin, cin));
            self.close_arith(open, m, roles);
        }
        Ok(Some(sum))
    }
}
