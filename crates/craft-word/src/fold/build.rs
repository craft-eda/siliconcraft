//! Terms built with the constructor of the fold graph, apart from a module.
//!
//! A pass that expands one op into many (`expand_array_get`) builds the new ops with the same
//! constructor that `canonicalize` rebuilds ops with ([`FoldGraph::mk`]: constants fold, the
//! first matching rule applies, equal terms are one node), so the result is already in normal
//! form and a run of `canonicalize` finds nothing to change. The builder is a graph of its own:
//! the values of the module that the term reads are leaves (frozen: no rule sees through them),
//! a free value made for the term is a node that is never merged, and [`TermBuilder::finish`]
//! lists the live nodes as a [`Built`], which holds no reference to a module. [`Built::splice`]
//! adds the ops to a module, interning each against the ops the module has
//! ([`ModuleTable`]), so a term that the module already holds is shared and not made again.
//!
//! The building part reads nothing of the module, so any number of builders run in parallel.
//! The splice is serial and costs the ops added.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::id::DpRegionId;

use super::{FoldGraph, FoldOpts, Term};
use crate::bits::Bits;
use crate::ids::{NONE, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::numbering::{ValueKey, ValueTable, is_numbered};
use crate::op::{OpKind, OpSpec, Pred};
use crate::undef::Anchor;

/// A node of a [`TermBuilder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Node(u32);

/// A term graph over leaves.
#[derive(Debug)]
pub struct TermBuilder {
    g: FoldGraph,
    leaves: Vec<(ValueId, u32)>,
    leaf_node: BTreeMap<u32, u32>,
    leaf_pos: BTreeMap<u32, u32>,
    anchors: BTreeMap<u32, Anchor>,
    array_reads: BTreeSet<u32>,
}

impl TermBuilder {
    /// An empty builder whose constructor applies the rules of `opts`.
    #[must_use]
    pub fn new(opts: FoldOpts) -> TermBuilder {
        let mut g = FoldGraph::empty(0);
        g.set_opts(opts);
        // The work bound of a graph that is read from a module sizes itself by the module; a
        // term is bounded by the pass that builds it.
        g.budget = u64::MAX;
        TermBuilder {
            g,
            leaves: Vec::new(),
            leaf_node: BTreeMap::new(),
            leaf_pos: BTreeMap::new(),
            anchors: BTreeMap::new(),
            array_reads: BTreeSet::new(),
        }
    }

    /// The node of the existing value `v` of `width` bits. One node for each value.
    pub fn leaf(&mut self, v: ValueId, width: u32) -> Node {
        if let Some(n) = self.leaf_node.get(&v.raw()) {
            return Node(*n);
        }
        let n = self.g.push(OpKind::Input, [0, 0], width, Vec::new());
        self.g.frozen[n as usize] = true;
        self.leaf_node.insert(v.raw(), n);
        self.leaf_pos
            .insert(n, u32::try_from(self.leaves.len()).unwrap_or(NONE));
        self.leaves.push((v, width));
        Node(n)
    }

    /// The node of the constant `bits`.
    pub fn konst(&mut self, bits: Bits) -> Node {
        Node(self.g.konst(bits))
    }

    /// A free value of `width` bits with the anchor `anchor`. Every call is a node of its own.
    pub fn undef(&mut self, width: u32, anchor: Option<Anchor>) -> Node {
        let n = self.g.push(OpKind::Undef, [0, 0], width, Vec::new());
        self.g.frozen[n as usize] = true;
        if let Some(a) = anchor {
            self.anchors.insert(n, a);
        }
        Node(n)
    }

    /// The width of a node.
    #[must_use]
    pub fn width(&self, n: Node) -> u32 {
        self.g.w(n.0)
    }

    /// `sel ? t : f`.
    pub fn mux(&mut self, sel: Node, t: Node, f: Node) -> Node {
        let w = self.width(t);
        self.term(Term::nary(OpKind::Mux, w, vec![sel.0, t.0, f.0]))
    }

    /// The compare `a pred b`.
    pub fn icmp(&mut self, pred: Pred, a: Node, b: Node) -> Node {
        self.term(Term::icmp(pred, a.0, b.0))
    }

    /// `width` bits of `a` from bit `low`.
    pub fn extract(&mut self, a: Node, low: u32, width: u32) -> Node {
        self.term(Term::extract(a.0, low, width))
    }

    /// An op of a plain operand list (`and`, `or`, `or_r`, `concat`, ...) of `width` bits.
    pub fn nary(&mut self, kind: OpKind, width: u32, args: &[Node]) -> Node {
        self.term(Term::nary(kind, width, args.iter().map(|a| a.0).collect()))
    }

    /// A zero or sign extension of `a` to `width` bits.
    pub fn ext(&mut self, kind: OpKind, a: Node, width: u32) -> Node {
        self.term(Term::new(kind, [0, 0], width, vec![a.0]))
    }

    /// A `onehot_mux` marked as the read of an array: kept as written (no rule sees through it
    /// and it is never merged), as `canonicalize` keeps it.
    pub fn array_read(&mut self, sel: Node, data: &[Node]) -> Node {
        let w = data.first().map_or(1, |d| self.width(*d));
        let mut args = vec![sel.0];
        args.extend(data.iter().map(|d| d.0));
        let n = self.g.push(OpKind::OnehotMux, [0, 0], w, args);
        self.g.frozen[n as usize] = true;
        self.array_reads.insert(n);
        Node(n)
    }

    fn term(&mut self, t: Term) -> Node {
        Node(self.g.mk(t, None))
    }

    /// Ends the building: the nodes that `roots` read, in an order in which every node comes
    /// after its operands, and the leaves they use.
    #[must_use]
    pub fn finish(self, roots: &[Node]) -> Built {
        let TermBuilder {
            g,
            leaves,
            leaf_pos,
            anchors,
            array_reads,
            ..
        } = self;
        let leaf_of = leaf_pos;
        let mut slot: BTreeMap<u32, BRef> = BTreeMap::new();
        let mut ops: Vec<BuiltOp> = Vec::new();
        let mut stack: Vec<(u32, bool)> = Vec::new();
        let mut out_roots = Vec::with_capacity(roots.len());
        for r in roots {
            let root = g.fin(r.0);
            stack.push((root, false));
            while let Some((n, expanded)) = stack.pop() {
                if slot.contains_key(&n) {
                    continue;
                }
                if let Some(l) = leaf_of.get(&n) {
                    slot.insert(n, BRef::Leaf(*l));
                    continue;
                }
                let args: Vec<u32> = g.args[n as usize].iter().map(|a| g.fin(*a)).collect();
                if !expanded {
                    stack.push((n, true));
                    for a in args.iter().rev() {
                        if !slot.contains_key(a) {
                            stack.push((*a, false));
                        }
                    }
                    continue;
                }
                let k = g.konst[n as usize];
                let bits = (k != NONE).then(|| g.consts[k as usize].clone());
                ops.push(BuiltOp {
                    kind: g.kind[n as usize],
                    attr: g.attr[n as usize],
                    width: g.width[n as usize],
                    args: args.iter().map(|a| slot[a]).collect(),
                    bits,
                    array_read: array_reads.contains(&n),
                    anchor: anchors.get(&n).copied(),
                });
                slot.insert(n, BRef::Op(u32::try_from(ops.len() - 1).unwrap_or(NONE)));
            }
            out_roots.push(slot[&root]);
        }
        Built {
            leaves,
            ops,
            roots: out_roots,
        }
    }
}

/// A reference inside a [`Built`]: a leaf by its position in [`Built::leaves`], or an op by its
/// position in [`Built::ops`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BRef {
    /// The leaf at this position.
    Leaf(u32),
    /// The op at this position.
    Op(u32),
}

/// An op of a [`Built`] term.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltOp {
    /// The kind.
    pub kind: OpKind,
    /// The attribute words, as the op stores them.
    pub attr: [u32; 2],
    /// The width of the result.
    pub width: u32,
    /// The operands.
    pub args: Vec<BRef>,
    /// The bits of a `const`.
    pub bits: Option<Bits>,
    /// The `onehot_mux` is marked as the read of an array.
    pub array_read: bool,
    /// The anchor of an `undef`.
    pub anchor: Option<Anchor>,
}

/// Terms detached from a module: the ops and the roots, over leaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    leaves: Vec<(ValueId, u32)>,
    ops: Vec<BuiltOp>,
    roots: Vec<BRef>,
}

impl Built {
    /// The values the terms read, with their widths, in the order of first use.
    #[must_use]
    pub fn leaves(&self) -> &[(ValueId, u32)] {
        &self.leaves
    }

    /// The ops, each after its operands.
    #[must_use]
    pub fn ops(&self) -> &[BuiltOp] {
        &self.ops
    }

    /// The roots, in the order given to [`TermBuilder::finish`].
    #[must_use]
    pub fn roots(&self) -> &[BRef] {
        &self.roots
    }

    /// Adds the ops to module `m` and returns the value of each root. `leaves` gives the value of
    /// each leaf, in the order of [`Built::leaves`]. With a `table` an op that the module (or an
    /// earlier splice with the same table) already holds is shared; a `onehot_mux` that is an
    /// array read and an `undef` are never shared. Every op but a constant carries `tag`; an
    /// `undef` carries its anchor and an array read its mark.
    ///
    /// # Errors
    /// The diagnostics of [`WordIr::add_op`] and of the edits of the mark and the anchor.
    pub fn splice(
        &self,
        ir: &mut WordIr,
        m: WModuleId,
        mut table: Option<&mut ModuleTable>,
        leaves: &[ValueId],
        tag: Option<DpRegionId>,
    ) -> Result<Vec<ValueId>, Diagnostic> {
        let mut made: Vec<ValueId> = Vec::with_capacity(self.ops.len());
        let get = |made: &[ValueId], r: BRef| match r {
            BRef::Leaf(i) => leaves[i as usize],
            BRef::Op(i) => made[i as usize],
        };
        for o in &self.ops {
            let args: Vec<ValueId> = o.args.iter().map(|r| get(&made, *r)).collect();
            let is_const = o.kind == OpKind::Const;
            let region = if is_const { None } else { tag };
            let key = (table.is_some() && is_numbered(o.kind) && !o.array_read).then(|| {
                ValueKey::of_parts(
                    o.kind,
                    if is_const { [0, 0] } else { o.attr },
                    o.width,
                    region.map_or(NONE, DpRegionId::raw),
                    args.iter().map(|a| a.raw()).collect(),
                    o.bits
                        .as_ref()
                        .map_or_else(Vec::new, |b| b.words().to_vec()),
                )
            });
            if let (Some(t), Some(k)) = (table.as_deref(), &key)
                && let Some(hit) = t.0.get(k)
            {
                made.push(hit);
                continue;
            }
            let spec = match o.kind {
                OpKind::Const => match &o.bits {
                    Some(b) => OpSpec::Const(b),
                    None => continue,
                },
                OpKind::Undef => OpSpec::Undef { width: o.width },
                OpKind::Icmp => OpSpec::Icmp {
                    pred: Pred::from_code(o.attr[0]).unwrap_or(Pred::Eq),
                    a: args[0],
                    b: args[1],
                },
                OpKind::Extract => OpSpec::Extract {
                    a: args[0],
                    low: o.attr[0],
                    width: o.width,
                },
                OpKind::Replicate => OpSpec::Replicate {
                    a: args[0],
                    count: o.attr[0],
                },
                OpKind::Zext | OpKind::Sext => OpSpec::Ext {
                    kind: o.kind,
                    a: args[0],
                    width: o.width,
                },
                OpKind::Mux => OpSpec::Mux {
                    sel: args[0],
                    t: args[1],
                    f: args[2],
                },
                OpKind::OnehotMux => OpSpec::OnehotMux {
                    sel: args[0],
                    data: &args[1..],
                },
                kind => OpSpec::Nary { kind, args: &args },
            };
            let op = ir.add_op(m, spec, region, None)?;
            let v = ValueId::new(ir.op_results(op).start);
            if o.array_read {
                ir.set_array_read(op)?;
            }
            if o.anchor.is_some() {
                ir.set_op_anchor(op, o.anchor)?;
            }
            if let (Some(t), Some(k)) = (table.as_deref_mut(), key) {
                t.0.intern(k, v);
            }
            made.push(v);
        }
        Ok(self.roots.iter().map(|r| get(&made, *r)).collect())
    }
}

/// The keys of the ops a module holds, so that a splice shares what is there.
#[derive(Clone, Debug, Default)]
pub struct ModuleTable(ValueTable);

impl ModuleTable {
    /// The table of module `m`: every op that has a key, the first of equal ones standing.
    #[must_use]
    pub fn of(ir: &WordIr, m: WModuleId) -> ModuleTable {
        let mut t = ValueTable::new();
        for op in ir.ops_of(m) {
            if let Some(k) = ValueKey::of(ir, op, &|v: ValueId| v.raw())
                && let Some(r) = ir.op_results(op).next()
                && !ir.is_array_read(op)
            {
                t.intern(k, ValueId::new(r));
            }
        }
        ModuleTable(t)
    }
}
