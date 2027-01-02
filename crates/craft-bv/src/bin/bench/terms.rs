//! A small builder of bit-vector terms on an [`Arena`], for the generators. It does not rewrite,
//! so a file has the shape that the generator wrote.

use craft_bv::term::{Arena, Op, TermId};
use craft_bv::value::Bv;

/// The terms, and the assertions over them.
#[derive(Default)]
pub(crate) struct B {
    pub(crate) a: Arena,
    pub(crate) asserts: Vec<TermId>,
}

macro_rules! bin {
    ($($name:ident $op:ident),*) => {$(
        pub(crate) fn $name(&mut self, x: TermId, y: TermId) -> TermId {
            self.bin(Op::$op, x, y)
        }
    )*};
}
macro_rules! cmp {
    ($($name:ident $op:ident),*) => {$(
        pub(crate) fn $name(&mut self, x: TermId, y: TermId) -> TermId {
            self.a.intern(Op::$op, 1, [x.0, y.0, 0])
        }
    )*};
}

impl B {
    pub(crate) fn var(&mut self, name: &str, w: u32) -> TermId {
        self.a.var(name, w)
    }

    pub(crate) fn w(&self, x: TermId) -> u32 {
        self.a.width(x)
    }

    pub(crate) fn c(&mut self, w: u32, v: u64) -> TermId {
        self.a.constant(&Bv::from_u64(w, v))
    }

    pub(crate) fn val(&mut self, v: &Bv) -> TermId {
        self.a.constant(v)
    }

    pub(crate) fn ones(&mut self, w: u32) -> TermId {
        self.a.constant(&Bv::ones(w))
    }

    pub(crate) fn msb_const(&mut self, w: u32) -> TermId {
        self.a.constant(&Bv::one_hot(w, w - 1))
    }

    fn bin(&mut self, op: Op, x: TermId, y: TermId) -> TermId {
        let w = self.w(x);
        debug_assert_eq!(w, self.w(y), "{op:?}");
        self.a.intern(op, w, [x.0, y.0, 0])
    }

    bin!(add Add, sub Sub, mul Mul, and And, or Or, xor Xor, udiv Udiv, urem Urem,
         sdiv Sdiv, srem Srem, shl Shl, lshr Lshr, ashr Ashr);
    cmp!(eq Eq, ult Ult, ule Ule, slt Slt, sle Sle);

    pub(crate) fn not(&mut self, x: TermId) -> TermId {
        let w = self.w(x);
        self.a.intern(Op::Not, w, [x.0, 0, 0])
    }

    pub(crate) fn neg(&mut self, x: TermId) -> TermId {
        let w = self.w(x);
        self.a.intern(Op::Neg, w, [x.0, 0, 0])
    }

    pub(crate) fn ne(&mut self, x: TermId, y: TermId) -> TermId {
        let e = self.eq(x, y);
        self.not(e)
    }

    pub(crate) fn ite(&mut self, c: TermId, x: TermId, y: TermId) -> TermId {
        let w = self.w(x);
        self.a.intern(Op::Ite, w, [c.0, x.0, y.0])
    }

    pub(crate) fn concat(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.w(x) + self.w(y);
        self.a.intern(Op::Concat, w, [x.0, y.0, 0])
    }

    /// `n` bits from bit `lo`.
    pub(crate) fn extract(&mut self, x: TermId, lo: u32, n: u32) -> TermId {
        self.a.intern(Op::Extract, n, [x.0, lo, 0])
    }

    pub(crate) fn sext(&mut self, x: TermId, w: u32) -> TermId {
        if self.w(x) == w {
            return x;
        }
        self.a.intern(Op::Sext, w, [x.0, 0, 0])
    }

    pub(crate) fn zext(&mut self, x: TermId, w: u32) -> TermId {
        let by = w - self.w(x);
        if by == 0 {
            return x;
        }
        let z = self.c(by, 0);
        self.concat(z, x)
    }

    /// All ones where the truth value `c` is 1, else 0.
    pub(crate) fn mask(&mut self, c: TermId, w: u32) -> TermId {
        let (o, z) = (self.ones(w), self.c(w, 0));
        self.ite(c, o, z)
    }

    pub(crate) fn shl_c(&mut self, x: TermId, n: u64) -> TermId {
        let k = self.c(self.w(x), n);
        self.shl(x, k)
    }

    pub(crate) fn lshr_c(&mut self, x: TermId, n: u64) -> TermId {
        let k = self.c(self.w(x), n);
        self.lshr(x, k)
    }

    /// Adds an assertion that the truth value `t` holds.
    pub(crate) fn assert(&mut self, t: TermId) {
        self.asserts.push(t);
    }

    /// Adds the assertion that `x` and `y` differ.
    pub(crate) fn assert_ne(&mut self, x: TermId, y: TermId) {
        let t = self.ne(x, y);
        self.assert(t);
    }
}
