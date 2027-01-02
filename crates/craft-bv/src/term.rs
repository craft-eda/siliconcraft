//! The term store: flat rows, each distinct term once.
//!
//! A truth value is a bit-vector of 1 bit. Operands are made before the term that uses them, so
//! the id order is a topological order.

use std::hash::{Hash, Hasher};

use hashbrown::HashTable;
use rustc_hash::{FxHashMap, FxHasher};

use crate::limits::{Caps, Count, TooLarge};
use crate::value::{Bv, limbs_of};

/// A term, by its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TermId(pub u32);

/// The operators. The ones after [`Op::Extract`] are only in formulas as read: the rewriter
/// expresses them with the ones before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
#[allow(missing_docs, reason = "the names are those of SMT-LIB")]
pub enum Op {
    Const,
    Var,
    Not,
    And,
    Xor,
    Add,
    Mul,
    Udiv,
    Urem,
    Shl,
    Lshr,
    Ashr,
    Eq,
    Ult,
    Slt,
    Ite,
    Concat,
    /// The bits from `args[1]` up; the width of the term is the number of bits.
    Extract,
    Or,
    Neg,
    Sub,
    Sdiv,
    Srem,
    Smod,
    Ule,
    Sle,
    Sext,
}

impl Op {
    /// The number of operands that are terms.
    #[must_use]
    pub fn arity(self) -> usize {
        match self {
            Self::Const | Self::Var => 0,
            Self::Not | Self::Neg | Self::Extract | Self::Sext => 1,
            Self::Ite => 3,
            _ => 2,
        }
    }
}

/// One row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Node {
    /// The operator.
    pub op: Op,
    /// The width in bits.
    pub width: u32,
    /// The operands. A constant has the start of its limbs in `args[0]`, a variable its number,
    /// an extract its lowest bit in `args[1]`.
    pub args: [u32; 3],
}

impl Node {
    /// The operand terms.
    pub fn children(&self) -> impl Iterator<Item = TermId> + use<> {
        self.args.into_iter().take(self.op.arity()).map(TermId)
    }
}

/// The terms of one formula.
#[derive(Clone, Default)]
pub struct Arena {
    nodes: Vec<Node>,
    limbs: Vec<u64>,
    table: HashTable<u32>,
    /// The name and width of each variable.
    vars: Vec<(String, u32)>,
    /// The result of [`Arena::mk_extract`] for a term, a lowest bit and a width, where the
    /// extract goes into more than one operand. Terms never change, so it stays valid.
    pub(crate) parts: FxHashMap<(TermId, u32, u32), TermId>,
    /// The result of an operator on operands that a rule of the rewriter found below a term, so
    /// that a term with many uses is rewritten once.
    pub(crate) made: FxHashMap<(Op, [u32; 3]), TermId>,
    /// The number of calls of `Arena::deep` that are open.
    pub(crate) depth: u32,
    caps: Caps,
    /// The first count that went over its limit.
    over: Option<TooLarge>,
}

fn hash(x: &impl Hash) -> u64 {
    let mut h = FxHasher::default();
    x.hash(&mut h);
    h.finish()
}

/// A row or the start of limbs. A count over its limit sets the flag of the arena, see
/// [`Arena::too_large`]; the limits are under the range of 32 bits, so the number fits until the
/// caller has read the flag.
fn offset(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Arena {
    fn row_hash(nodes: &[Node], limbs: &[u64], id: u32) -> u64 {
        let n = &nodes[id as usize];
        if n.op == Op::Const {
            let at = n.args[0] as usize;
            hash(&(n.width, &limbs[at..at + limbs_of(n.width)]))
        } else {
            hash(n)
        }
    }

    fn grew(&mut self, count: Count, n: usize) {
        let limit = self.caps.of(count);
        if n > limit as usize && self.over.is_none() {
            self.over = Some(TooLarge { count, limit });
        }
    }

    /// Sets the limits of the counts.
    pub fn set_caps(&mut self, caps: Caps) {
        self.caps = caps;
    }

    /// The limits of the counts.
    #[must_use]
    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// The first count that went over its limit. The terms made after that are still sound, but
    /// the work is to stop: the next read of this is the place to do so.
    #[must_use]
    pub fn too_large(&self) -> Option<TooLarge> {
        self.over
    }

    fn insert(&mut self, h: u64, n: Node) -> TermId {
        let id = offset(self.nodes.len());
        self.grew(Count::Terms, self.nodes.len() + 1);
        self.nodes.push(n);
        let (nodes, limbs) = (&self.nodes, &self.limbs);
        self.table
            .insert_unique(h, id, |&i| Self::row_hash(nodes, limbs, i));
        TermId(id)
    }

    /// The term with this row, made when it is new. It does not rewrite.
    pub fn intern(&mut self, op: Op, width: u32, args: [u32; 3]) -> TermId {
        debug_assert!(op != Op::Const && width > 0);
        let n = Node { op, width, args };
        let h = hash(&n);
        if let Some(&i) = self.table.find(h, |&i| self.nodes[i as usize] == n) {
            return TermId(i);
        }
        self.insert(h, n)
    }

    /// The constant `v`.
    pub fn constant(&mut self, v: &Bv) -> TermId {
        let h = hash(&(v.width(), v.limbs()));
        let same = |&i: &u32| {
            let n = &self.nodes[i as usize];
            let at = n.args[0] as usize;
            n.op == Op::Const
                && n.width == v.width()
                && self.limbs[at..at + v.limbs().len()] == *v.limbs()
        };
        if let Some(&i) = self.table.find(h, same) {
            return TermId(i);
        }
        let at = offset(self.limbs.len());
        self.limbs.extend_from_slice(v.limbs());
        self.grew(Count::Limbs, self.limbs.len());
        self.insert(
            h,
            Node {
                op: Op::Const,
                width: v.width(),
                args: [at, 0, 0],
            },
        )
    }

    /// A new variable.
    pub fn var(&mut self, name: &str, width: u32) -> TermId {
        let v = self.vars.len() as u32;
        self.vars.push((name.to_owned(), width));
        self.intern(Op::Var, width, [v, 0, 0])
    }

    /// An empty store with the same variables, each with the same number.
    #[must_use]
    pub fn with_same_vars(&self) -> Self {
        Self {
            vars: self.vars.clone(),
            caps: self.caps,
            ..Self::default()
        }
    }

    /// The term of variable number `v`.
    pub fn var_term(&mut self, v: u32) -> TermId {
        let w = self.vars[v as usize].1;
        self.intern(Op::Var, w, [v, 0, 0])
    }

    /// The name and width of each variable.
    #[must_use]
    pub fn vars(&self) -> &[(String, u32)] {
        &self.vars
    }

    /// The row of a term.
    #[must_use]
    pub fn node(&self, t: TermId) -> Node {
        self.nodes[t.0 as usize]
    }

    /// The width of a term.
    #[must_use]
    pub fn width(&self, t: TermId) -> u32 {
        self.node(t).width
    }

    /// The value of a constant term.
    #[must_use]
    pub fn value(&self, t: TermId) -> Option<Bv> {
        let n = self.node(t);
        let at = n.args[0] as usize;
        (n.op == Op::Const)
            .then(|| Bv::from_limbs(n.width, self.limbs[at..at + limbs_of(n.width)].to_vec()))
    }

    /// The number of rows.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// True without rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The terms that `roots` reach, operands first.
    #[must_use]
    pub fn cone(&self, roots: &[TermId]) -> Vec<TermId> {
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = roots.to_vec();
        while let Some(t) = stack.pop() {
            if !std::mem::replace(&mut seen[t.0 as usize], true) {
                stack.extend(self.node(t).children());
            }
        }
        (0..self.nodes.len() as u32)
            .filter(|&i| seen[i as usize])
            .map(TermId)
            .collect()
    }
}
