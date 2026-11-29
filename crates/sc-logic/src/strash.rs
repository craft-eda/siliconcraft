//! Structural hashing of the XAG: the key of a gate, the folds that need no table and the table.
//!
//! This is the one place that decides which gates are the same gate. [`crate::Xag`] builds every
//! gate through [`fold_and`] or [`fold_xor`], looks the key up in a [`StrashTable`] and makes the
//! node only on a miss; later the lowerer and the gate sink of the adders of `sc-synth` move
//! onto it.
//!
//! Source of the rules (published, read for this file):
//!
//! - mockturtle `include/mockturtle/networks/xag.hpp`, `xag_network::create_and` and
//!   `create_xor` (`lsils/mockturtle` at `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`): an AND of
//!   equal nodes is the operand (same polarity) or 0, an AND with the constant is 0 or the
//!   operand, an XOR of equal nodes is the constant of the parity of the complements, an XOR
//!   with the constant is the operand with the polarity, and the XOR is stored with
//!   uncomplemented operands and the parity on the result.
//! - ABC `src/aig/gia/giaHash.c`, `Gia_ManHashAnd` and `Gia_ManHashXorReal`
//!   (`YosysHQ/abc` at `6c5104934c90eb3cdef9ea063318f7588908a185`), and `src/base/abc/abcAig.c`,
//!   `Abc_AigAnd` (the `strash` command): the same trivial cases; the XOR of ABC is stored with
//!   uncomplemented operands and the parity on the result too.
//! - ABC `src/aig/aig/aigOper.c`, `Aig_And` (same commit): with `fAddStrash` the two-level
//!   identities of Brummayer and Biere (reference key `brummayer06`); [`fold_and_two_level`] is that block.
//!   `Aig_ObjIsExorType` of the same file is [`xor_shape`].
//!
//! Restructured: one key type and one table instead of a table inside each network, and the
//! operands are literals (an edge carries the polarity), so ABC's pointer compares are literal
//! compares. The decisions are the same.
//!
//! The key holds a tag (a datapath region of the Bit IR; 0 for none). Two gates over the same
//! operands with different tags are two gates, so a region keeps its own gates.

use crate::network::LocalLit;

/// The identity of a gate: its kind, its operands in literal order and the region tag it hashes
/// in. An XOR key has uncomplemented operands (the parity goes on the result, [`Fold::Gate`]).
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct StrashKey {
    xor: bool,
    a: LocalLit,
    b: LocalLit,
    tag: u32,
}

impl StrashKey {
    /// The key of `a & b` in `tag`: the operands in literal order, as `fold_and` makes it.
    #[must_use]
    pub fn and(a: LocalLit, b: LocalLit, tag: u32) -> StrashKey {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        StrashKey {
            xor: false,
            a,
            b,
            tag,
        }
    }

    /// The kind of the gate.
    #[must_use]
    pub fn kind(self) -> crate::net::Kind {
        if self.xor {
            crate::net::Kind::Xor
        } else {
            crate::net::Kind::And
        }
    }

    /// Whether the gate is an XOR.
    #[must_use]
    pub fn is_xor(self) -> bool {
        self.xor
    }

    /// The operands in literal order.
    #[must_use]
    pub fn fanins(self) -> [LocalLit; 2] {
        [self.a, self.b]
    }

    /// The region tag the gate hashes in.
    #[must_use]
    pub fn tag(self) -> u32 {
        self.tag
    }
}

/// What a gate over two literals is, before any node is made.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum Fold {
    /// No gate: the value is this literal (a constant, or one of the operands).
    Lit(LocalLit),
    /// The gate of `key`, with the result complemented when `flip` (an XOR with an odd number of
    /// complemented operands; an AND never flips).
    Gate {
        /// The key of the gate to look up or make.
        key: StrashKey,
        /// Whether the result is the complement of the gate.
        flip: bool,
    },
}

impl Fold {
    /// The literal of a gate whose node is `node`, with the complement of the fold.
    #[must_use]
    pub fn with_node(self, node: LocalLit) -> LocalLit {
        match self {
            Fold::Lit(l) => l,
            Fold::Gate { flip, .. } => {
                if flip {
                    node.not()
                } else {
                    node
                }
            }
        }
    }
}

/// `a & b`: the trivial cases of `Abc_AigAnd` and `create_and`, else the gate.
#[must_use]
pub fn fold_and(a: LocalLit, b: LocalLit, tag: u32) -> Fold {
    if a == LocalLit::FALSE || b == LocalLit::FALSE || a == b.not() {
        return Fold::Lit(LocalLit::FALSE);
    }
    if a == LocalLit::TRUE || a == b {
        return Fold::Lit(b);
    }
    if b == LocalLit::TRUE {
        return Fold::Lit(a);
    }
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    Fold::Gate {
        key: StrashKey {
            xor: false,
            a: x,
            b: y,
            tag,
        },
        flip: false,
    }
}

/// `a ^ b`: the trivial cases of `create_xor`, else the gate over the uncomplemented operands
/// with the parity of the complements on the result.
#[must_use]
pub fn fold_xor(a: LocalLit, b: LocalLit, tag: u32) -> Fold {
    let flip = a.is_compl() != b.is_compl();
    let (pa, pb) = (
        LocalLit::new(a.node(), false),
        LocalLit::new(b.node(), false),
    );
    if pa == pb {
        return Fold::Lit(if flip {
            LocalLit::TRUE
        } else {
            LocalLit::FALSE
        });
    }
    if pa == LocalLit::FALSE {
        return Fold::Lit(if flip { pb.not() } else { pb });
    }
    if pb == LocalLit::FALSE {
        return Fold::Lit(if flip { pa.not() } else { pa });
    }
    // A constant operand with a polarity: the parity of both complements is `flip`, and the
    // polarity of the constant node is already in it (the constant 1 is node 0 complemented).
    let (x, y) = if pa <= pb { (pa, pb) } else { (pb, pa) };
    Fold::Gate {
        key: StrashKey {
            xor: true,
            a: x,
            b: y,
            tag,
        },
        flip,
    }
}

/// The operands of an AND gate, `None` for any other node (an input, a register, an XOR).
pub type AndFanins<'a> = &'a dyn Fn(u32) -> Option<[LocalLit; 2]>;

fn is(l: Option<LocalLit>, other: LocalLit) -> bool {
    l == Some(other)
}

/// The two operands of an AND and their operands, for the rules of [`fold_and_two_level`].
/// `p0` is the operand with the lower node number; `fa`, `fb` are the operands of `p0` and `fc`,
/// `fd` those of `p1` (`None` for a node that is no AND gate).
struct Two<'a> {
    p0: LocalLit,
    p1: LocalLit,
    fa: Option<LocalLit>,
    fb: Option<LocalLit>,
    fc: Option<LocalLit>,
    fd: Option<LocalLit>,
    tag: u32,
    fanins: AndFanins<'a>,
}

fn neg(l: Option<LocalLit>) -> Option<LocalLit> {
    l.map(LocalLit::not)
}

fn eq(x: Option<LocalLit>, y: Option<LocalLit>) -> bool {
    x.is_some() && x == y
}

impl Two<'_> {
    fn again(&self, x: LocalLit, y: LocalLit) -> Fold {
        fold_and_two_level(x, y, self.tag, self.fanins)
    }

    /// One operand is an operand of the other (or its complement).
    fn one_in_other(&self) -> Option<Fold> {
        let (p0, p1) = (self.p0, self.p1);
        let (fa, fb, fc, fd) = (self.fa, self.fb, self.fc, self.fd);
        if p0.is_compl() {
            if is(fa, p1.not()) || is(fb, p1.not()) {
                return Some(Fold::Lit(p1));
            }
            if is(fb, p1) && fa.is_some() {
                return fa.map(|x| self.again(x.not(), p1));
            }
            if is(fa, p1) && fb.is_some() {
                return fb.map(|y| self.again(y.not(), p1));
            }
        } else {
            if is(fa, p1.not()) || is(fb, p1.not()) {
                return Some(Fold::Lit(LocalLit::FALSE));
            }
            if is(fa, p1) || is(fb, p1) {
                return Some(Fold::Lit(p0));
            }
        }
        if p1.is_compl() {
            if is(fc, p0.not()) || is(fd, p0.not()) {
                return Some(Fold::Lit(p0));
            }
            if is(fd, p0) && fc.is_some() {
                return fc.map(|x| self.again(x.not(), p0));
            }
            if is(fc, p0) && fd.is_some() {
                return fd.map(|y| self.again(y.not(), p0));
            }
        } else {
            if is(fc, p0.not()) || is(fd, p0.not()) {
                return Some(Fold::Lit(LocalLit::FALSE));
            }
            if is(fc, p0) || is(fd, p0) {
                return Some(Fold::Lit(p1));
            }
        }
        None
    }

    /// Both operands are ANDs without complement.
    fn both_plain(&self) -> Option<Fold> {
        let (fa, fb, fc, fd) = (self.fa, self.fb, self.fc, self.fd);
        if eq(fa, neg(fc)) || eq(fa, neg(fd)) || eq(fb, neg(fc)) || eq(fb, neg(fd)) {
            return Some(Fold::Lit(LocalLit::FALSE));
        }
        if (eq(fa, fc) || eq(fb, fc)) && fd.is_some() {
            return fd.map(|d| self.again(self.p0, d));
        }
        if (eq(fb, fc) || eq(fb, fd)) && fa.is_some() {
            return fa.map(|x| self.again(x, self.p1));
        }
        if (eq(fa, fd) || eq(fb, fd)) && fc.is_some() {
            return fc.map(|c| self.again(self.p0, c));
        }
        if (eq(fa, fc) || eq(fa, fd)) && fb.is_some() {
            return fb.map(|y| self.again(y, self.p1));
        }
        None
    }

    /// The first operand is complemented, the second is not.
    fn first_complemented(&self) -> Option<Fold> {
        let (fa, fb, fc, fd) = (self.fa, self.fb, self.fc, self.fd);
        if eq(fa, neg(fc)) || eq(fa, neg(fd)) || eq(fb, neg(fc)) || eq(fb, neg(fd)) {
            return Some(Fold::Lit(self.p1));
        }
        if (eq(fb, fc) || eq(fb, fd)) && fa.is_some() {
            return fa.map(|x| self.again(x.not(), self.p1));
        }
        if (eq(fa, fc) || eq(fa, fd)) && fb.is_some() {
            return fb.map(|y| self.again(y.not(), self.p1));
        }
        None
    }

    /// The second operand is complemented, the first is not.
    fn second_complemented(&self) -> Option<Fold> {
        let (fa, fb, fc, fd) = (self.fa, self.fb, self.fc, self.fd);
        if eq(fc, neg(fa)) || eq(fc, neg(fb)) || eq(fd, neg(fa)) || eq(fd, neg(fb)) {
            return Some(Fold::Lit(self.p0));
        }
        if (eq(fd, fa) || eq(fd, fb)) && fc.is_some() {
            return fc.map(|c| self.again(c.not(), self.p0));
        }
        if (eq(fc, fa) || eq(fc, fb)) && fd.is_some() {
            return fd.map(|d| self.again(d.not(), self.p0));
        }
        None
    }

    /// Both operands are complemented: `!(a & b) & !(c & d)`.
    fn both_complemented(&self) -> Option<Fold> {
        let (fa, fb, fc, fd) = (self.fa, self.fb, self.fc, self.fd);
        let not_of = |l: Option<LocalLit>| Fold::Lit(l.unwrap_or(LocalLit::FALSE).not());
        if eq(fa, fd) && eq(fb, neg(fc)) {
            return Some(not_of(fa));
        }
        if eq(fb, fc) && eq(fa, neg(fd)) {
            return Some(not_of(fb));
        }
        if eq(fa, fc) && eq(fb, neg(fd)) {
            return Some(not_of(fa));
        }
        if eq(fb, fd) && eq(fa, neg(fc)) {
            return Some(not_of(fb));
        }
        None
    }
}

/// `a & b` with the two-level identities of `Aig_And` under `fAddStrash` (`aigOper.c`, the
/// block that cites <http://fmv.jku.at/papers/BrummayerBiere-MEMICS06.pdf>). `fanins` gives
/// the operands of an AND gate. The result is the one-level fold of what the rules leave.
///
/// The rules read two levels (the operands of the operands) and are equalities of Boolean
/// functions: contradiction (`x & !x` somewhere in a conjunction of ANDs), subsumption (an
/// operand already holds in the other), idempotence (a shared operand) and substitution
/// (`!(a & b) & a` is `a & !b`). ABC applies them to every node of the package; here they apply
/// to AND gates only, because an XOR node has no AND operands to read. The rules that read an
/// operand of the lower node inside the higher one (`one_in_other` for `p0`) cannot fire when
/// node numbers are topological, as in ABC; they are kept as in the source.
#[must_use]
pub fn fold_and_two_level(a: LocalLit, b: LocalLit, tag: u32, fanins: AndFanins<'_>) -> Fold {
    // The trivial cases first, as `Aig_And`.
    if let Fold::Lit(l) = fold_and(a, b, tag) {
        return Fold::Lit(l);
    }
    if fanins(a.node()).is_none() && fanins(b.node()).is_none() {
        return fold_and(a, b, tag);
    }
    // The node with the lower number is `p0`.
    let (p0, p1) = if a.node() > b.node() { (b, a) } else { (a, b) };
    let split = |l: LocalLit| fanins(l.node()).map_or([None, None], |[x, y]| [Some(x), Some(y)]);
    let [fa, fb] = split(p0);
    let [fc, fd] = split(p1);
    let two = Two {
        p0,
        p1,
        fa,
        fb,
        fc,
        fd,
        tag,
        fanins,
    };
    let found = two
        .one_in_other()
        .or_else(|| match (p0.is_compl(), p1.is_compl()) {
            (false, false) => two.both_plain(),
            (true, false) => two.first_complemented(),
            (false, true) => two.second_complemented(),
            (true, true) => two.both_complemented(),
        });
    found.unwrap_or_else(|| fold_and(p0, p1, tag))
}

/// Whether `[p, q]` and `[r, s]` are the operands `(a, b)` and `(!a, !b)` of two ANDs over two
/// different variables, in either order.
fn complementary_pairs(x: [LocalLit; 2], y: [LocalLit; 2]) -> bool {
    let [p, q] = x;
    if p.node() == q.node() {
        return false;
    }
    let flipped = |a: LocalLit, b: LocalLit| a.node() == b.node() && a != b;
    (flipped(p, y[0]) && flipped(q, y[1])) || (flipped(p, y[1]) && flipped(q, y[0]))
}

/// An XOR shape: an AND over the complements of two ANDs with complementary operand pairs
/// (`Aig_ObjIsExorType` of `aigOper.c`; the `census` rule of the logic optimisation).
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct XorShape {
    /// The two operands of the XOR, as literals: the gate is `x ^ y` with the polarity they
    /// carry, so the top of the shape is exactly `x ^ y`.
    pub x: LocalLit,
    /// The second operand.
    pub y: LocalLit,
    /// The inner ANDs, in operand order of the top.
    pub inner: [u32; 2],
}

/// Whether the AND with operands `top` is an XOR shape. `fanins` gives the operands of an AND
/// gate. The top is `!p & !q` over two different AND gates `p` and `q` whose operands are
/// `(x, y)` and `(!x, !y)` in either order; it equals `x ^ y` for the operands of the first
/// inner AND.
#[must_use]
pub fn xor_shape(top: [LocalLit; 2], fanins: AndFanins<'_>) -> Option<XorShape> {
    let [t0, t1] = top;
    if !t0.is_compl() || !t1.is_compl() || t0.node() == t1.node() {
        return None;
    }
    let (px, py) = (fanins(t0.node())?, fanins(t1.node())?);
    if !complementary_pairs(px, py) {
        return None;
    }
    Some(XorShape {
        x: px[0],
        y: px[1],
        inner: [t0.node(), t1.node()],
    })
}

/// The table of the gates made: key to the literal of the node that was made for it. Open
/// addressing with linear probing over a power of two slots and a fixed hash of the key, so a
/// lookup costs the same on every run and no iteration order exists. It is only looked up and
/// filled.
#[derive(Clone, Debug, Default)]
pub struct StrashTable {
    slots: Vec<Option<(StrashKey, LocalLit)>>,
    len: usize,
}

impl StrashTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> StrashTable {
        StrashTable::default()
    }

    /// An empty table with room for `n` gates.
    #[must_use]
    pub fn with_capacity(n: usize) -> StrashTable {
        let mut t = StrashTable::default();
        t.grow_to((n * 2).next_power_of_two().max(8));
        t
    }

    fn hash(key: &StrashKey) -> usize {
        // splitmix64 over the words of the key.
        let mut h = u64::from(key.a.raw()) << 32 | u64::from(key.b.raw());
        h ^= u64::from(key.tag) << 1 | u64::from(key.xor);
        h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        h ^= h >> 31;
        // Only the low bits pick the slot.
        usize::try_from(h & 0xFFFF_FFFF).unwrap_or(0)
    }

    fn grow_to(&mut self, n: usize) {
        let old = std::mem::replace(&mut self.slots, vec![None; n]);
        self.len = 0;
        for (k, v) in old.into_iter().flatten() {
            self.insert(k, v);
        }
    }

    /// The slot of `key`, or the empty slot where it would go.
    fn find(&self, key: &StrashKey) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = StrashTable::hash(key) & mask;
        while let Some((k, _)) = &self.slots[i] {
            if k == key {
                break;
            }
            i = (i + 1) & mask;
        }
        i
    }

    /// The node made for `key`, as the positive literal it was inserted with.
    #[must_use]
    pub fn get(&self, key: &StrashKey) -> Option<LocalLit> {
        if self.slots.is_empty() {
            return None;
        }
        self.slots[self.find(key)].map(|(_, v)| v)
    }

    /// Records the node made for `key`. Returns the earlier entry, if any.
    pub fn insert(&mut self, key: StrashKey, node: LocalLit) -> Option<LocalLit> {
        if (self.len + 1) * 2 > self.slots.len() {
            self.grow_to((self.slots.len() * 2).max(8));
        }
        let i = self.find(&key);
        let old = self.slots[i].map(|(_, v)| v);
        if old.is_none() {
            self.len += 1;
        }
        self.slots[i] = Some((key, node));
        old
    }

    /// The number of gates in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// True when the table holds no gate.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Empties the table, keeping its room.
    pub fn clear(&mut self) {
        self.slots.fill(None);
        self.len = 0;
    }
}
