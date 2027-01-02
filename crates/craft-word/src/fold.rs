//! Canonicalization and constant folding of the Word IR: the rules and the graph that applies
//! them to one module.
//!
//! The rules are peephole rewrites in the sense of McKeeman (1965) and of the canonicalization
//! of MLIR and CIRCT's `comb` dialect: a constant folds, an identity drops an operand, a bit
//! move is one extract or concat, a select with equal arms is its arm, and a compare has one
//! canonical predicate. Every rule is an equality on the Word semantics (or, for
//! [`Rule::UndefArm`], a refinement of a free value), so a rewritten module refines the
//! module before it.
//!
//! [`FoldGraph::load`] reads one module into a dense local graph with one node for each value.
//! [`FoldGraph::run`] visits the combinational nodes in a topological order and rebuilds each
//! through `FoldGraph::mk`, the one constructor: it folds all-constant operands with the
//! reference evaluator (so a result with a don't-care bit is never folded), applies the first
//! rule that matches and otherwise interns the node in a table keyed by [`ValueKey`], so folding
//! and common subexpression elimination are one fixed point. A rule builds what it needs with
//! the same constructor, so its operands are already in normal form and the result is too.
//! [`FoldGraph::plan`] lists what to add, replace and kill, and [`FoldPlan::apply`] makes the
//! edits.
//!
//! - Marks. A node that carries a datapath region tag, a `onehot_mux` that is the read of an
//!   array and every state, port and instance node is frozen: rules do not see through it, it
//!   is never rewritten or interned, and it is never killed. So no tag is changed, and no
//!   array read is folded or lost. A rule never turns one arithmetic op into two.
//! - Words on a cycle, and every op that reads one, are not visited and keep their ops.
//! - Dead code. An op that lost its last reader to a rewrite is killed, with the ops that only
//!   it read. An op that had no reader before the pass is left as it is.
//! - Work. The constructor counts its calls; past `64 * nodes + 4096` it stops applying rules
//!   and only interns ([`FoldStats::over_budget`]), and the rules nest at most [`MAX_DEPTH`]
//!   deep. Both are work bounds, not quality gates, and never time.

#![allow(
    clippy::many_single_char_names,
    clippy::doc_markdown,
    reason = "a, b, x, y are operands, w a width, n a node, t a term; the names of authors in the page"
)]

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use crate::decode::{Graph, decode};

use craft_api::diag::Diagnostic;
use craft_core::sorted::SortedMap;

use crate::bits::Bits;
use crate::eval::eval_comb;
use crate::ids::{NONE, OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::numbering::{ValueKey, ValueTable, is_numbered};
use crate::op::{OpKind, OpSpec, Pred};
use crate::rank::ValueRank;

mod arms;
mod array;
mod build;
mod compare;
mod divide;
mod narrowing;
pub use arms::{ARM_CLONES, ARM_VISITS, FIELD_BITS, MODULE_CLONES};
pub use array::{ArrayFolds, array_get_folds};
pub use build::{BRef, Built, BuiltOp, ModuleTable, Node, TermBuilder};
pub use compare::{FoldFlag, FoldMutation, FoldOpts};
pub use narrowing::{NarrowOpts, NarrowRule, NarrowStats};

/// The deepest nesting of rule applications: a rule builds a term and the term folds.
pub const MAX_DEPTH: u32 = 48;

macro_rules! rules {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// A rewrite rule. Each has its own unit test and its own count.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Rule {
            $(
                #[doc = concat!("The rule `", $name, "`.")]
                $variant,
            )*
        }

        impl Rule {
            /// Every rule, in declaration order.
            pub const ALL: &'static [Rule] = &[$(Rule::$variant),*];

            /// The name that metrics and tests use.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(Rule::$variant => $name,)*
                }
            }
        }
    };
}

rules! {
    ConstFold => "const_fold",
    AndZero => "and_zero",
    AndOnes => "and_ones",
    AndSelf => "and_self",
    AndNotSelf => "and_not_self",
    OrOnes => "or_ones",
    OrZero => "or_zero",
    OrSelf => "or_self",
    OrNotSelf => "or_not_self",
    OrEqUlt => "or_eq_ult",
    XorZero => "xor_zero",
    XorSelf => "xor_self",
    AddZero => "add_zero",
    SubZero => "sub_zero",
    SubSelf => "sub_self",
    MulOne => "mul_one",
    MulZero => "mul_zero",
    ShiftZero => "shift_zero",
    DoubleNot => "double_not",
    DoubleNeg => "double_neg",
    ExtractFull => "extract_full",
    ExtractOfExtract => "extract_of_extract",
    ExtractOfConcat => "extract_of_concat",
    ExtractOfZext => "extract_of_zext",
    ExtractOfSext => "extract_of_sext",
    ConcatFlatten => "concat_flatten",
    ConcatAdjacent => "concat_adjacent",
    ConcatSext => "concat_sext",
    ZextOfZext => "zext_of_zext",
    SextOfSext => "sext_of_sext",
    ReplicateOne => "replicate_one",
    MuxConstSelect => "mux_const_select",
    MuxSame => "mux_same",
    MuxBool => "mux_bool",
    MuxNotBool => "mux_not_bool",
    MuxNotSelect => "mux_not_select",
    MuxNested => "mux_nested",
    UndefArm => "undef_arm",
    OnehotConst => "onehot_const",
    OnehotSame => "onehot_same",
    OnehotPair => "onehot_pair",
    PredNe => "pred_ne",
    PredUgt => "pred_ugt",
    PredUge => "pred_uge",
    PredUle => "pred_ule",
    PredSgt => "pred_sgt",
    PredSge => "pred_sge",
    PredSle => "pred_sle",
    CmpSelf => "cmp_self",
    UltZero => "ult_zero",
    ZeroUlt => "zero_ult",
    UltOne => "ult_one",
    OnesUlt => "ones_ult",
    UltOnes => "ult_ones",
    EqZext => "eq_zext",
    EqConcat => "eq_concat",
    SltZero => "slt_zero",
    ArmSpecialise => "arm_specialise",
    DecoderExtract => "decoder_extract",
    ShiftConst => "shift_const",
    MinMaxOrder => "min_max_order",
    SubCompare => "sub_compare",
    AddEqCarryFree => "add_eq_carry_free",
    SubEqZero => "sub_eq_zero",
    AddUltBorrow => "add_ult_borrow",
    DivPow2U => "div_pow2_u",
    ModPow2U => "mod_pow2_u",
    DivPow2S => "div_pow2_s",
    ModPow2S => "mod_pow2_s",
}

/// The number of rules.
const RULES: usize = Rule::ALL.len();

/// What a rule returns.
enum Out {
    /// An existing node.
    Node(u32),
    /// A constant.
    Const(Bits),
    /// A term, which is folded in turn.
    Term(Term),
}

/// An op that is not built yet: its kind, attributes, width and operand nodes.
#[derive(Clone, Debug)]
struct Term {
    kind: OpKind,
    attr: [u32; 2],
    width: u32,
    args: Vec<u32>,
}

impl Term {
    fn new(kind: OpKind, attr: [u32; 2], width: u32, args: Vec<u32>) -> Term {
        Term {
            kind,
            attr,
            width,
            args,
        }
    }

    fn nary(kind: OpKind, width: u32, args: Vec<u32>) -> Term {
        Term::new(kind, [0, 0], width, args)
    }

    fn not(width: u32, a: u32) -> Term {
        Term::nary(OpKind::Not, width, vec![a])
    }

    fn extract(a: u32, low: u32, width: u32) -> Term {
        Term::new(OpKind::Extract, [low, 0], width, vec![a])
    }

    fn icmp(pred: Pred, a: u32, b: u32) -> Term {
        Term::new(OpKind::Icmp, [u32::from(pred.code()), 0], 1, vec![a, b])
    }
}

/// The value 0 of `w` bits.
fn zeros(w: u32) -> Bits {
    Bits::zero(w)
}

/// The value with every one of `w` bits set.
fn ones(w: u32) -> Bits {
    let n = (w as usize).div_ceil(32);
    let mut words = vec![u32::MAX; n];
    if !w.is_multiple_of(32)
        && let Some(last) = words.last_mut()
    {
        *last = (1u32 << (w % 32)) - 1;
    }
    Bits::from_raw(w, words)
}

/// Bits `lo` to `lo + w` of `b`.
fn bits_range(b: &Bits, lo: u32, w: u32) -> Bits {
    let n = (w as usize).div_ceil(32);
    let mut words = vec![0u32; n];
    for i in 0..w {
        if b.bit(lo + i) {
            words[(i / 32) as usize] |= 1 << (i % 32);
        }
    }
    Bits::from_raw(w, words)
}

fn is_all(b: &Bits, one: bool) -> bool {
    (0..b.width()).all(|i| b.bit(i) == one)
}

/// The op of `kind` over constant operands, evaluated with the reference evaluator, when every
/// bit of the result is cared about.
/// The fold graph as the graph of the decode: a key is a node, and an equal value is one node.
impl Graph for FoldGraph {
    fn kind(&self, n: u32) -> Option<OpKind> {
        Some(self.vk(n))
    }

    fn args(&self, n: u32) -> Option<Vec<u32>> {
        Some(self.args[n as usize].iter().map(|a| self.fin(*a)).collect())
    }

    fn constant(&self, n: u32) -> Option<Bits> {
        self.cb(n).cloned()
    }

    fn width(&self, n: u32) -> Option<u32> {
        Some(self.w(n))
    }

    fn pred(&self, n: u32) -> Option<Pred> {
        (self.vk(n) == OpKind::Icmp)
            .then(|| Pred::from_code(self.attr[n as usize][0]))
            .flatten()
    }

    fn extract_low(&self, n: u32) -> Option<u32> {
        (self.vk(n) == OpKind::Extract).then(|| self.attr[n as usize][0])
    }
}

fn eval_const(kind: OpKind, attr: [u32; 2], width: u32, args: &[&Bits]) -> Option<Bits> {
    let mut ir = WordIr::new();
    let m = ir.add_module("fold").ok()?;
    let mut vals = Vec::with_capacity(args.len());
    for b in args {
        let op = ir.add_op(m, OpSpec::Const(b), None, None).ok()?;
        vals.push(ValueId::new(ir.op_results(op).start));
    }
    let spec = match kind {
        OpKind::Icmp => OpSpec::Icmp {
            pred: Pred::from_code(attr[0])?,
            a: *vals.first()?,
            b: *vals.get(1)?,
        },
        OpKind::Extract => OpSpec::Extract {
            a: *vals.first()?,
            low: attr[0],
            width,
        },
        OpKind::Replicate => OpSpec::Replicate {
            a: *vals.first()?,
            count: attr[0],
        },
        OpKind::Zext | OpKind::Sext => OpSpec::Ext {
            kind,
            a: *vals.first()?,
            width,
        },
        OpKind::Mux => OpSpec::Mux {
            sel: *vals.first()?,
            t: *vals.get(1)?,
            f: *vals.get(2)?,
        },
        OpKind::OnehotMux => OpSpec::OnehotMux {
            sel: *vals.first()?,
            data: vals.get(1..)?,
        },
        k if is_numbered(k) && k != OpKind::Const => OpSpec::Nary { kind, args: &vals },
        _ => return None,
    };
    let op = ir.add_op(m, spec, None, None).ok()?;
    let out = ValueId::new(ir.op_results(op).start);
    let all = eval_comb(&ir, m, &[]).ok()?;
    let (_, v) = all.into_iter().find(|(id, _)| *id == out)?;
    v.is_known().then_some(v.bits)
}

/// One operand of an op that is not built: a constant, or a value that nothing is known of.
#[derive(Clone, Copy, Debug)]
pub enum Operand<'a> {
    /// A constant without x or z bits.
    Const(&'a Bits),
    /// Any other value.
    Opaque,
}

/// What a deciding constant makes of an op.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decided {
    /// The operand at this position.
    Arg(usize),
    /// A constant.
    Const(Bits),
}

/// The rules that constant operands decide, in one place for the graph and for the frontend,
/// which folds ops as it builds them: [`Rule::ConstFold`] ([`fold_constants`]), then the rules
/// of [`decide_operands`].
#[must_use]
pub fn decide(
    kind: OpKind,
    attr: [u32; 2],
    width: u32,
    args: &[Operand<'_>],
) -> Option<(Rule, Decided)> {
    fold_constants(kind, attr, width, args)
        .map(|b| (Rule::ConstFold, Decided::Const(b)))
        .or_else(|| decide_operands(kind, width, args))
}

/// [`Rule::ConstFold`]: the op over constant operands, when every operand is a constant and
/// every bit of the result is cared about. `attr` and `width` are those of the op.
#[must_use]
pub fn fold_constants(
    kind: OpKind,
    attr: [u32; 2],
    width: u32,
    args: &[Operand<'_>],
) -> Option<Bits> {
    if kind == OpKind::Const || args.is_empty() {
        return None;
    }
    let consts: Option<Vec<&Bits>> = args
        .iter()
        .map(|a| match a {
            Operand::Const(b) => Some(*b),
            Operand::Opaque => None,
        })
        .collect();
    eval_const(kind, attr, width, &consts?)
}

/// The rules that one deciding constant operand makes, whatever the other operands are:
/// [`Rule::AndZero`], [`Rule::OrOnes`], [`Rule::MuxConstSelect`] and a `mux` with two equal
/// constant arms ([`Rule::MuxSame`]).
#[must_use]
pub fn decide_operands<'a>(
    kind: OpKind,
    width: u32,
    args: &[Operand<'a>],
) -> Option<(Rule, Decided)> {
    let konst = |a: &Operand<'a>| match *a {
        Operand::Const(b) => Some(b),
        Operand::Opaque => None,
    };
    match (kind, args) {
        (OpKind::And, _) if args.iter().filter_map(konst).any(|b| is_all(b, false)) => {
            Some((Rule::AndZero, Decided::Const(zeros(width))))
        }
        (OpKind::Or, _) if args.iter().filter_map(konst).any(|b| is_all(b, true)) => {
            Some((Rule::OrOnes, Decided::Const(ones(width))))
        }
        (OpKind::Mux, [sel, t, f]) => {
            if let Some(c) = konst(sel) {
                return Some((
                    Rule::MuxConstSelect,
                    Decided::Arg(if c.bit(0) { 1 } else { 2 }),
                ));
            }
            match (konst(t), konst(f)) {
                (Some(a), Some(b)) if a == b => Some((Rule::MuxSame, Decided::Arg(1))),
                _ => None,
            }
        }
        _ => None,
    }
}

/// What a run did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldStats {
    /// How often each rule fired, by [`Rule::ALL`] position.
    pub fired: [u32; RULES],
    /// Combinational nodes that were visited.
    pub visited: u32,
    /// Combinational nodes that were not: on a word cycle or reading one.
    pub cyclic: u32,
    /// Whether the work bound was reached, so some rules were not tried.
    pub over_budget: bool,
    /// Arms of selects left as they are because they exceeded a bound of rule 6.
    pub arm_over_budget: u32,
}

impl Default for FoldStats {
    fn default() -> Self {
        FoldStats {
            fired: [0; RULES],
            visited: 0,
            cyclic: 0,
            over_budget: false,
            arm_over_budget: 0,
        }
    }
}

impl FoldStats {
    /// How often `rule` fired.
    #[must_use]
    pub fn count(&self, rule: Rule) -> u32 {
        self.fired[rule as usize]
    }

    /// Adds `other` to this.
    pub fn add(&mut self, other: &FoldStats) {
        for (a, b) in self.fired.iter_mut().zip(&other.fired) {
            *a += *b;
        }
        self.visited += other.visited;
        self.cyclic += other.cyclic;
        self.over_budget |= other.over_budget;
        self.arm_over_budget += other.arm_over_budget;
    }

    /// The number of rule applications.
    #[must_use]
    pub fn total(&self) -> u32 {
        self.fired.iter().sum()
    }
}

/// A reference to a value in a plan: one that exists, or the result of the `i`-th new op.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ref {
    /// A value of the module.
    Old(ValueId),
    /// The result of `FoldPlan::new_ops[i]`.
    New(usize),
}

/// An op to add.
#[derive(Clone, Debug)]
pub struct NewOp {
    kind: OpKind,
    attr: [u32; 2],
    width: u32,
    args: Vec<Ref>,
    bits: Option<Bits>,
}

/// The edits of one module: ops to add, values to replace and ops to kill.
#[derive(Clone, Debug, Default)]
pub struct FoldPlan {
    /// The ops to add, in an order in which every operand is made before it is read.
    pub new_ops: Vec<NewOp>,
    /// `(old, new)` for every value that another replaces, in increasing order of `old`.
    pub replace: Vec<(ValueId, Ref)>,
    /// The ops that nothing reads any more, in increasing order.
    pub dead: Vec<OpId>,
}

impl FoldPlan {
    /// Whether the plan changes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.new_ops.is_empty() && self.replace.is_empty() && self.dead.is_empty()
    }

    /// Makes the edits in module `m`: adds the ops, makes the readers read the new values and
    /// kills the dead ops.
    ///
    /// # Errors
    /// The diagnostics of the edits of the Word IR, which only a fault of the rules causes.
    pub fn apply(&self, ir: &mut WordIr, m: WModuleId) -> Result<(), Diagnostic> {
        let mut made: Vec<ValueId> = Vec::with_capacity(self.new_ops.len());
        let get = |made: &[ValueId], r: Ref| match r {
            Ref::Old(v) => v,
            Ref::New(i) => made[i],
        };
        for n in &self.new_ops {
            let args: Vec<ValueId> = n.args.iter().map(|r| get(&made, *r)).collect();
            let spec = match n.kind {
                OpKind::Const => match &n.bits {
                    Some(b) => OpSpec::Const(b),
                    None => continue,
                },
                OpKind::Icmp => OpSpec::Icmp {
                    pred: Pred::from_code(n.attr[0]).unwrap_or(Pred::Eq),
                    a: args[0],
                    b: args[1],
                },
                OpKind::Extract => OpSpec::Extract {
                    a: args[0],
                    low: n.attr[0],
                    width: n.width,
                },
                OpKind::Replicate => OpSpec::Replicate {
                    a: args[0],
                    count: n.attr[0],
                },
                OpKind::Zext | OpKind::Sext => OpSpec::Ext {
                    kind: n.kind,
                    a: args[0],
                    width: n.width,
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
            let op = ir.add_op(m, spec, None, None)?;
            made.push(ValueId::new(ir.op_results(op).start));
        }
        let map: BTreeMap<ValueId, ValueId> = self
            .replace
            .iter()
            .map(|(old, new)| (*old, get(&made, *new)))
            .collect();
        ir.replace_uses_map(&map)?;
        ir.kill_ops(&self.dead)
    }
}

/// The module as a graph of values, and the table that folds and merges them.
#[derive(Debug)]
pub struct FoldGraph {
    kind: Vec<OpKind>,
    attr: Vec<[u32; 2]>,
    width: Vec<u32>,
    args: Vec<Vec<u32>>,
    /// The index in `consts` of a constant node, or `NONE`.
    konst: Vec<u32>,
    consts: Vec<Bits>,
    /// The node that stands for this one after the pass; itself when nothing replaces it.
    rep: Vec<u32>,
    /// A node the rules do not see through and that is never rewritten.
    frozen: Vec<bool>,
    /// The ops that read the value, counting new nodes.
    readers: Vec<u32>,
    /// The value and the op of each node of the module, in node order.
    old_value: Vec<ValueId>,
    old_op: Vec<OpId>,
    /// Whether the op of the node may be killed when nothing reads it.
    killable: Vec<bool>,
    /// The readers a node had before the pass, from every op.
    first_readers: Vec<u32>,
    /// The nodes read by the ops that stay as they are.
    root_args: Vec<u32>,
    /// The nodes read by every op that is no combinational op with one result.
    sink_args: Vec<u32>,
    /// The width that `narrow` gives the arithmetic op of each node (see `narrowing.rs`).
    narrow_k: Vec<u32>,
    /// The combinational nodes in the order they are visited.
    order: Vec<u32>,
    table: ValueTable,
    stats: FoldStats,
    work: u64,
    budget: u64,
    depth: u32,
    opts: FoldOpts,
    /// Set while an arm of rule 6 is built.
    join: Option<arms::Join>,
}

impl FoldGraph {
    /// Reads module `m` of `ir`.
    #[must_use]
    pub fn load(ir: &WordIr, m: WModuleId) -> FoldGraph {
        let ops = ir.ops_of(m);
        let rank = ValueRank::of_results(ir, &ops);
        let mut g = FoldGraph::empty(rank.len());
        let (pos_of, pure_op) = g.fill_nodes(ir, &ops, &rank);
        g.count_readers(ir, &ops, &rank);
        g.visiting_order(ir, &ops, &rank, &pos_of, &pure_op);
        g.find_roots(ir, &ops, &rank, &pure_op);
        g
    }

    /// A graph of `n` nodes, none filled in.
    fn empty(n: usize) -> FoldGraph {
        FoldGraph {
            kind: vec![OpKind::Input; n],
            attr: vec![[0, 0]; n],
            width: vec![0; n],
            args: vec![Vec::new(); n],
            konst: vec![NONE; n],
            consts: Vec::new(),
            rep: (0..u32::try_from(n).unwrap_or(u32::MAX)).collect(),
            frozen: vec![true; n],
            readers: vec![0; n],
            old_value: vec![ValueId::new(0); n],
            old_op: vec![OpId::new(0); n],
            killable: vec![false; n],
            first_readers: vec![0; n],
            root_args: Vec::new(),
            sink_args: Vec::new(),
            narrow_k: Vec::new(),
            order: Vec::new(),
            table: ValueTable::new(),
            stats: FoldStats::default(),
            work: 0,
            budget: 64 * n as u64 + 4096,
            depth: 0,
            opts: FoldOpts::default(),
            join: None,
        }
    }

    /// Fills the columns of every node. Returns the position of the op that makes each node,
    /// and which ops are combinational.
    fn fill_nodes(
        &mut self,
        ir: &WordIr,
        ops: &[OpId],
        rank: &ValueRank,
    ) -> (Vec<usize>, Vec<bool>) {
        let node = |v: ValueId| rank.rank(v.raw());
        let mut pos_of = vec![usize::MAX; rank.len()];
        let mut pure_op = vec![false; ops.len()];
        for (i, op) in ops.iter().enumerate() {
            let results = ir.op_results(*op);
            let kind = ir.op_kind(*op);
            let one = results.len() == 1;
            let tagged = ir.op_dp_region(*op).is_some();
            let array = ir.is_array_read(*op);
            // An op that reads or makes an array is opaque to the rules, which know widths only.
            let typed = results
                .clone()
                .chain(ir.op_args(*op).into_iter().map(ValueId::raw))
                .any(|v| ir.value_ty(ValueId::new(v)).is_array());
            // The array and memory ops have a key for `gvn` and are not rewritten here: the rules
            // know widths only, and a `bitcast` changes a type.
            let widths_only = !matches!(
                kind,
                OpKind::ArrayCreate
                    | OpKind::ArrayGet
                    | OpKind::ArrayInject
                    | OpKind::Bitcast
                    | OpKind::ReadPort
                    | OpKind::Shiftx
                    | OpKind::Macc
            );
            pure_op[i] = is_numbered(kind) && widths_only && one && !typed;
            for r in results {
                let Some(k) = node(ValueId::new(r)) else {
                    continue;
                };
                let k = k as usize;
                pos_of[k] = i;
                self.kind[k] = kind;
                self.attr[k] = ir.op_attr(*op);
                self.width[k] = ir.value_width(ValueId::new(r));
                self.old_value[k] = ValueId::new(r);
                self.old_op[k] = *op;
                self.frozen[k] = !pure_op[i] || tagged || array;
                self.killable[k] =
                    one && ((pure_op[i] && !tagged && !array) || kind == OpKind::Undef);
                if pure_op[i] {
                    self.args[k] = ir.op_args(*op).into_iter().filter_map(&node).collect();
                }
                if kind == OpKind::Const && !tagged {
                    self.konst[k] = u32::try_from(self.consts.len()).unwrap_or(NONE);
                    self.consts.push(ir.const_bits(*op));
                }
            }
        }
        (pos_of, pure_op)
    }

    /// The readers of each node before the pass, from every op.
    fn count_readers(&mut self, ir: &WordIr, ops: &[OpId], rank: &ValueRank) {
        for op in ops {
            for a in ir.op_args(*op) {
                if let Some(k) = rank.rank(a.raw()) {
                    self.first_readers[k as usize] += 1;
                }
            }
        }
        self.readers.clone_from(&self.first_readers);
    }

    /// The visiting order: Kahn over the combinational ops, lowest op first. The ops that
    /// never become ready sit on a word cycle or read one: they are counted and not killed.
    fn visiting_order(
        &mut self,
        ir: &WordIr,
        ops: &[OpId],
        rank: &ValueRank,
        pos_of: &[usize],
        pure_op: &[bool],
    ) {
        let node = |v: ValueId| rank.rank(v.raw());
        let mut pending = vec![0u32; ops.len()];
        let mut users: Vec<Vec<usize>> = vec![Vec::new(); ops.len()];
        for (i, op) in ops.iter().enumerate() {
            if !pure_op[i] {
                continue;
            }
            for a in ir.op_args(*op) {
                let Some(k) = node(a) else { continue };
                let p = pos_of[k as usize];
                if p != usize::MAX && pure_op[p] {
                    pending[i] += 1;
                    users[p].push(i);
                }
            }
        }
        let mut ready: BinaryHeap<Reverse<usize>> = (0..ops.len())
            .filter(|i| pure_op[*i] && pending[*i] == 0)
            .map(Reverse)
            .collect();
        let mut visited = vec![false; ops.len()];
        while let Some(Reverse(i)) = ready.pop() {
            visited[i] = true;
            let v = ir.op_results(ops[i]).start;
            if let Some(k) = node(ValueId::new(v)) {
                self.order.push(k);
            }
            for u in &users[i] {
                pending[*u] -= 1;
                if pending[*u] == 0 {
                    ready.push(Reverse(*u));
                }
            }
        }
        for (i, op) in ops.iter().enumerate() {
            if pure_op[i] && !visited[i] {
                self.stats.cyclic += 1;
                if let Some(k) = node(ValueId::new(ir.op_results(*op).start)) {
                    self.killable[k as usize] = false;
                }
            }
        }
    }

    /// The nodes read by the ops that stay: every op that cannot be killed, and the ones that
    /// nothing read.
    fn find_roots(&mut self, ir: &WordIr, ops: &[OpId], rank: &ValueRank, pure_op: &[bool]) {
        let node = |v: ValueId| rank.rank(v.raw());
        for (i, op) in ops.iter().enumerate() {
            if !pure_op[i] {
                for a in ir.op_args(*op) {
                    if let Some(k) = node(a) {
                        self.sink_args.push(k);
                    }
                }
            }
        }
        for (i, op) in ops.iter().enumerate() {
            let stays = if pure_op[i] || ir.op_results(*op).len() == 1 {
                node(ValueId::new(ir.op_results(*op).start)).is_none_or(|k| {
                    let k = k as usize;
                    !self.killable[k] || self.first_readers[k] == 0
                })
            } else {
                true
            };
            if stays {
                for a in ir.op_args(*op) {
                    if let Some(k) = node(a) {
                        self.root_args.push(k);
                    }
                }
            }
        }
    }

    /// The dense view that the analysis of [`crate::facts`] reads. Call it before a run: the
    /// view is of the nodes that the module has.
    #[must_use]
    pub fn dense(&self) -> crate::facts::Dense<'_> {
        crate::facts::Dense {
            kind: &self.kind,
            attr: &self.attr,
            width: &self.width,
            args: &self.args,
            konst: &self.konst,
            consts: &self.consts,
            order: &self.order,
            sinks: &self.sink_args,
        }
    }

    /// The number of nodes of the module before the run.
    #[must_use]
    pub fn old_nodes(&self) -> usize {
        self.old_value.len()
    }

    // ----- reading the graph -----

    /// The kind that a rule sees: a frozen node is a leaf.
    fn vk(&self, n: u32) -> OpKind {
        if self.frozen[n as usize] {
            OpKind::Input
        } else {
            self.kind[n as usize]
        }
    }

    fn cb(&self, n: u32) -> Option<&Bits> {
        let k = self.konst[n as usize];
        (!self.frozen[n as usize] && k != NONE).then(|| &self.consts[k as usize])
    }

    fn is_zero(&self, n: u32) -> bool {
        self.cb(n).is_some_and(|b| is_all(b, false))
    }

    fn is_ones(&self, n: u32) -> bool {
        self.cb(n).is_some_and(|b| is_all(b, true))
    }

    fn is_value(&self, n: u32, v: u64) -> bool {
        self.cb(n).is_some_and(|b| {
            b.width() <= 64 && (0..b.width()).all(|i| b.bit(i) == (v >> i & 1 == 1))
                || b.width() > 64 && v == 0 && is_all(b, false)
        })
    }

    fn w(&self, n: u32) -> u32 {
        self.width[n as usize]
    }

    /// The operands of `n` when it is an unfrozen op of `kind`.
    fn as_op(&self, n: u32, kind: OpKind) -> Option<&[u32]> {
        (self.vk(n) == kind).then(|| self.args[n as usize].as_slice())
    }

    /// `x` when `n` is `not x`.
    fn not_of(&self, n: u32) -> Option<u32> {
        self.as_op(n, OpKind::Not).map(|a| a[0])
    }

    // ----- building -----

    fn push(&mut self, kind: OpKind, attr: [u32; 2], width: u32, args: Vec<u32>) -> u32 {
        let id = u32::try_from(self.kind.len()).unwrap_or(u32::MAX);
        for a in &args {
            self.readers[*a as usize] += 1;
        }
        self.kind.push(kind);
        self.attr.push(attr);
        self.width.push(width);
        self.args.push(args);
        self.konst.push(NONE);
        self.rep.push(id);
        self.frozen.push(false);
        self.readers.push(0);
        self.killable.push(true);
        id
    }

    /// The node of the constant `bits`.
    fn konst(&mut self, bits: Bits) -> u32 {
        let key = ValueKey::of_const(&bits);
        if let Some(v) = self.table.get(&key) {
            return v.raw();
        }
        let id = self.push(OpKind::Const, [0, 0], bits.width(), Vec::new());
        self.konst[id as usize] = u32::try_from(self.consts.len()).unwrap_or(NONE);
        self.consts.push(bits);
        self.table.replace(key, ValueId::new(id));
        id
    }

    fn key_of(t: &Term) -> ValueKey {
        ValueKey::of_parts(t.kind, t.attr, t.width, NONE, t.args.clone(), Vec::new())
    }

    /// The node of `t` as it is: the node that has its key, or a new one (`id` when given).
    fn intern(&mut self, t: Term, id: Option<u32>) -> u32 {
        let key = Self::key_of(&t);
        if let Some(v) = self.table.get(&key) {
            let hit = v.raw();
            let order = t.kind == OpKind::Icmp
                && matches!(Pred::from_code(t.attr[0]), Some(Pred::Ult | Pred::Slt));
            if order && let Some(j) = &mut self.join {
                j.joined |= hit < j.start && j.live.get(hit as usize).copied().unwrap_or(false);
            }
            return hit;
        }
        let node = match id {
            Some(i) => {
                self.args[i as usize] = t.args;
                i
            }
            None => self.push(t.kind, t.attr, t.width, t.args),
        };
        self.table.replace(key, ValueId::new(node));
        node
    }

    /// The node for the op `t`: folded, rewritten by the first rule that matches, or interned.
    /// `id` is the node of an existing op that `t` is the form of, which a term that no rule
    /// changes keeps.
    fn mk(&mut self, t: Term, id: Option<u32>) -> u32 {
        self.work += 1;
        if self.work > self.budget {
            self.stats.over_budget = true;
        }
        if !self.stats.over_budget && self.depth < MAX_DEPTH {
            self.depth += 1;
            let hit = self.fold(&t);
            let done = hit.map(|(rule, out)| {
                self.stats.fired[rule as usize] += 1;
                match out {
                    Out::Node(n) => n,
                    Out::Const(b) => self.konst(b),
                    Out::Term(t2) => self.mk(t2, None),
                }
            });
            self.depth -= 1;
            if let Some(n) = done {
                return n;
            }
        }
        self.intern(t, id)
    }

    /// Visits every combinational node and rebuilds it.
    pub fn run(&mut self) {
        let order = std::mem::take(&mut self.order);
        for k in &order {
            self.visit(*k);
        }
        self.order = order;
        if self.opts.has(FoldFlag::Arms) {
            self.specialise_arms();
        }
        if self.opts.has(FoldFlag::SubCompare) {
            self.fuse_sub_compare();
        }
    }

    fn visit(&mut self, n: u32) {
        let i = n as usize;
        self.stats.visited += 1;
        let args: Vec<u32> = self.args[i].iter().map(|a| self.rep[*a as usize]).collect();
        if self.frozen[i] {
            self.args[i] = args;
            return;
        }
        let r = if self.kind[i] == OpKind::Const {
            let key = ValueKey::of_const(&self.consts[self.konst[i] as usize]);
            self.table.intern(key, ValueId::new(n)).raw()
        } else {
            let t = Term::new(self.kind[i], self.attr[i], self.width[i], args);
            self.mk(t, Some(n))
        };
        self.rep[i] = r;
    }

    /// What the run did.
    #[must_use]
    pub fn stats(&self) -> &FoldStats {
        &self.stats
    }

    // ----- the plan -----

    /// The nodes that the module reads: from the roots, through the final nodes.
    pub(crate) fn live_nodes(&self) -> Vec<bool> {
        let mut live = vec![false; self.kind.len()];
        let mut stack: Vec<u32> = self.root_args.iter().map(|a| self.fin(*a)).collect();
        while let Some(n) = stack.pop() {
            if std::mem::replace(&mut live[n as usize], true) {
                continue;
            }
            for a in &self.args[n as usize] {
                stack.push(self.fin(*a));
            }
        }
        live
    }

    /// The edits that make the module the graph.
    #[must_use]
    pub fn plan(&self) -> FoldPlan {
        let old = self.old_value.len();
        let live = self.live_nodes();
        let mut plan = FoldPlan::default();
        let mut slot: SortedMap<u32, usize> = SortedMap::new();
        for n in self.new_order(&live, old) {
            let args = self.args[n]
                .iter()
                .map(|a| self.reference(self.fin(*a), &slot))
                .collect();
            slot.insert(u32::try_from(n).unwrap_or(NONE), plan.new_ops.len());
            plan.new_ops.push(NewOp {
                kind: self.kind[n],
                attr: self.attr[n],
                width: self.width[n],
                args,
                bits: (self.konst[n] != NONE).then(|| self.consts[self.konst[n] as usize].clone()),
            });
        }
        for (n, alive) in live.iter().enumerate().take(old) {
            let r = self.fin(u32::try_from(n).unwrap_or(NONE));
            // A value that only dead ops read goes to a new op that nothing needs: no entry.
            if r as usize != n && ((r as usize) < old || live[r as usize]) {
                plan.replace
                    .push((self.old_value[n], self.reference(r, &slot)));
            }
            if self.killable[n] && !alive && (self.first_readers[n] > 0 || r as usize != n) {
                plan.dead.push(self.old_op[n]);
            }
        }
        plan.dead.sort_unstable();
        plan.dead.dedup();
        plan
    }

    /// The live new nodes, each after the new nodes it reads. A rule that runs after other nodes
    /// were made (rule 12a) points an older node at a newer one, so the order of the indexes is
    /// not an order of the reads. Iterative post-order, ties by index, so it is deterministic.
    fn new_order(&self, live: &[bool], old: usize) -> Vec<usize> {
        let total = self.kind.len();
        let mut done = vec![false; total];
        let mut out = Vec::new();
        let mut stack: Vec<(usize, bool)> = Vec::new();
        for first in old..total {
            if !live[first] || done[first] {
                continue;
            }
            stack.push((first, false));
            while let Some((n, expanded)) = stack.pop() {
                if expanded {
                    out.push(n);
                    continue;
                }
                if std::mem::replace(&mut done[n], true) {
                    continue;
                }
                stack.push((n, true));
                for a in self.args[n].iter().rev() {
                    let r = self.fin(*a) as usize;
                    if r >= old && r < total && !done[r] {
                        stack.push((r, false));
                    }
                }
            }
        }
        out
    }

    fn reference(&self, n: u32, slot: &SortedMap<u32, usize>) -> Ref {
        if (n as usize) < self.old_value.len() {
            Ref::Old(self.old_value[n as usize])
        } else {
            Ref::New(slot.get(&n).copied().unwrap_or(0))
        }
    }

    // ----- the rules -----

    /// The first rule that matches `t`.
    fn fold(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let operands: Vec<Operand<'_>> = t
            .args
            .iter()
            .map(|a| self.cb(*a).map_or(Operand::Opaque, Operand::Const))
            .collect();
        if let Some((rule, d)) = decide(t.kind, t.attr, t.width, &operands) {
            return Some((
                rule,
                match d {
                    Decided::Const(b) => Out::Const(b),
                    Decided::Arg(i) => Out::Node(t.args[i]),
                },
            ));
        }
        match t.kind {
            OpKind::And => self.fold_and(t),
            OpKind::Or => self.fold_or(t),
            OpKind::Xor => self.fold_xor(t),
            OpKind::Add => self.fold_add(t),
            OpKind::Sub => self.fold_sub(t),
            OpKind::Mul => self.fold_mul(t),
            OpKind::Shl | OpKind::ShrU | OpKind::ShrS => {
                self.fold_shift(t).or_else(|| self.const_shift(t))
            }
            OpKind::Not => self
                .as_op(t.args[0], OpKind::Not)
                .map(|a| (Rule::DoubleNot, Out::Node(a[0]))),
            OpKind::Neg => self
                .as_op(t.args[0], OpKind::Neg)
                .map(|a| (Rule::DoubleNeg, Out::Node(a[0]))),
            OpKind::Extract => self.fold_extract(t),
            OpKind::Concat => self.fold_concat(t),
            OpKind::Zext => self.as_op(t.args[0], OpKind::Zext).map(|a| {
                (
                    Rule::ZextOfZext,
                    Out::Term(Term::new(OpKind::Zext, [0, 0], t.width, vec![a[0]])),
                )
            }),
            OpKind::Sext => self.as_op(t.args[0], OpKind::Sext).map(|a| {
                (
                    Rule::SextOfSext,
                    Out::Term(Term::new(OpKind::Sext, [0, 0], t.width, vec![a[0]])),
                )
            }),
            OpKind::Replicate if t.attr[0] == 1 => Some((Rule::ReplicateOne, Out::Node(t.args[0]))),
            OpKind::Mux => self.fold_mux(t),
            OpKind::OnehotMux => self.fold_onehot(t),
            OpKind::Icmp => self.fold_icmp(t),
            OpKind::DivU | OpKind::ModU | OpKind::DivS | OpKind::ModS => self.fold_div_pow2(t),
            _ => None,
        }
    }

    /// The result of an operator over `rest` after operands were dropped: the identity when
    /// none are left, the operand when one is, else the operator over them.
    fn left(kind: OpKind, width: u32, rest: Vec<u32>, empty: Bits) -> Out {
        match rest.len() {
            0 => Out::Const(empty),
            1 => Out::Node(rest[0]),
            _ => Out::Term(Term::nary(kind, width, rest)),
        }
    }

    /// The operands of `t` that are not the constant for which `drop` holds, when some are.
    fn without(&self, t: &Term, drop: &dyn Fn(&FoldGraph, u32) -> bool) -> Option<Vec<u32>> {
        let rest: Vec<u32> = t.args.iter().copied().filter(|a| !drop(self, *a)).collect();
        (rest.len() < t.args.len()).then_some(rest)
    }

    /// The operands of `t` with repeats removed, when there are some.
    fn deduped(t: &Term) -> Option<Vec<u32>> {
        let mut rest: Vec<u32> = Vec::with_capacity(t.args.len());
        for a in &t.args {
            if !rest.contains(a) {
                rest.push(*a);
            }
        }
        (rest.len() < t.args.len()).then_some(rest)
    }

    /// Whether two operands of `t` are a value and its `not`.
    fn has_complement(&self, t: &Term) -> bool {
        t.args
            .iter()
            .any(|a| self.not_of(*a).is_some_and(|x| t.args.contains(&x)))
    }

    fn fold_and(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let w = t.width;
        if let Some(rest) = self.without(t, &|g, a| g.is_ones(a)) {
            return Some((Rule::AndOnes, Self::left(OpKind::And, w, rest, ones(w))));
        }
        if let Some(rest) = Self::deduped(t) {
            return Some((Rule::AndSelf, Self::left(OpKind::And, w, rest, ones(w))));
        }
        if self.has_complement(t) {
            return Some((Rule::AndNotSelf, Out::Const(zeros(w))));
        }
        None
    }

    fn fold_or(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let w = t.width;
        if let Some(rest) = self.without(t, &|g, a| g.is_zero(a)) {
            return Some((Rule::OrZero, Self::left(OpKind::Or, w, rest, zeros(w))));
        }
        if let Some(rest) = Self::deduped(t) {
            return Some((Rule::OrSelf, Self::left(OpKind::Or, w, rest, zeros(w))));
        }
        if self.has_complement(t) {
            return Some((Rule::OrNotSelf, Out::Const(ones(w))));
        }
        self.or_eq_ult(t)
    }

    /// `or(eq(a, b), ult(a, b))` is `not ult(b, a)` and `or(eq(a, b), ult(b, a))` is
    /// `not ult(a, b)`.
    fn or_eq_ult(&mut self, t: &Term) -> Option<(Rule, Out)> {
        if t.width != 1 {
            return None;
        }
        let pred = |g: &FoldGraph, n: u32, p: Pred| -> Option<(u32, u32)> {
            let a = g.as_op(n, OpKind::Icmp)?;
            (Pred::from_code(g.attr[n as usize][0]) == Some(p)).then(|| (a[0], a[1]))
        };
        for (i, e) in t.args.iter().enumerate() {
            let Some((a, b)) = pred(self, *e, Pred::Eq) else {
                continue;
            };
            for (j, l) in t.args.iter().enumerate() {
                if i == j {
                    continue;
                }
                let Some((p, q)) = pred(self, *l, Pred::Ult) else {
                    continue;
                };
                let (x, y) = if (p, q) == (a, b) || (p, q) == (b, a) {
                    // ult(p, q) with {p, q} = {a, b}: eq or ult(p, q) is not ult(q, p).
                    (q, p)
                } else {
                    continue;
                };
                let lt = self.mk(Term::icmp(Pred::Ult, x, y), None);
                let n = self.mk(Term::not(1, lt), None);
                let mut rest: Vec<u32> = t
                    .args
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| *k != i && *k != j)
                    .map(|(_, a)| *a)
                    .collect();
                rest.push(n);
                return Some((Rule::OrEqUlt, Self::left(OpKind::Or, 1, rest, zeros(1))));
            }
        }
        None
    }

    fn fold_xor(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let w = t.width;
        if let Some(rest) = self.without(t, &|g, a| g.is_zero(a)) {
            return Some((Rule::XorZero, Self::left(OpKind::Xor, w, rest, zeros(w))));
        }
        for (i, a) in t.args.iter().enumerate() {
            if let Some(j) = t.args[i + 1..].iter().position(|b| b == a) {
                let j = i + 1 + j;
                let rest: Vec<u32> = t
                    .args
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| *k != i && *k != j)
                    .map(|(_, a)| *a)
                    .collect();
                return Some((Rule::XorSelf, Self::left(OpKind::Xor, w, rest, zeros(w))));
            }
        }
        None
    }

    fn fold_add(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let w = t.width;
        let rest = self.without(t, &|g, a| g.is_zero(a))?;
        Some((Rule::AddZero, Self::left(OpKind::Add, w, rest, zeros(w))))
    }

    fn fold_sub(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let (a, b) = (t.args[0], t.args[1]);
        if self.is_zero(b) {
            return Some((Rule::SubZero, Out::Node(a)));
        }
        (a == b).then(|| (Rule::SubSelf, Out::Const(zeros(t.width))))
    }

    fn fold_mul(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let (a, b) = (t.args[0], t.args[1]);
        if self.is_zero(a) || self.is_zero(b) {
            return Some((Rule::MulZero, Out::Const(zeros(t.width))));
        }
        if self.is_value(b, 1) {
            return Some((Rule::MulOne, Out::Node(a)));
        }
        self.is_value(a, 1).then_some((Rule::MulOne, Out::Node(b)))
    }

    fn fold_shift(&mut self, t: &Term) -> Option<(Rule, Out)> {
        self.is_zero(t.args[1])
            .then(|| (Rule::ShiftZero, Out::Node(t.args[0])))
    }

    fn fold_extract(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let (x, low, w) = (t.args[0], t.attr[0], t.width);
        if low == 0 && w == self.w(x) {
            return Some((Rule::ExtractFull, Out::Node(x)));
        }
        if let Some(hit) = self.decoder_extract(x, low, w) {
            return Some(hit);
        }
        match self.vk(x) {
            OpKind::Extract => {
                let (y, l2) = (self.args[x as usize][0], self.attr[x as usize][0]);
                Some((
                    Rule::ExtractOfExtract,
                    Out::Term(Term::extract(y, l2 + low, w)),
                ))
            }
            OpKind::Concat => {
                let parts = self.args[x as usize].clone();
                let mut pieces: Vec<u32> = Vec::new();
                let mut off = 0u32;
                for p in parts.iter().rev() {
                    let wp = self.w(*p);
                    let lo = low.max(off);
                    let hi = (low + w).min(off + wp);
                    if lo < hi {
                        let piece = self.mk(Term::extract(*p, lo - off, hi - lo), None);
                        pieces.push(piece);
                    }
                    off += wp;
                }
                pieces.reverse();
                let out = if pieces.len() == 1 {
                    Out::Node(pieces[0])
                } else {
                    Out::Term(Term::nary(OpKind::Concat, w, pieces))
                };
                Some((Rule::ExtractOfConcat, out))
            }
            OpKind::Zext => {
                let y = self.args[x as usize][0];
                let wy = self.w(y);
                if low + w <= wy {
                    Some((Rule::ExtractOfZext, Out::Term(Term::extract(y, low, w))))
                } else if low >= wy {
                    Some((Rule::ExtractOfZext, Out::Const(zeros(w))))
                } else {
                    // Over the edge of the operand: its bits from `low`, then zeros.
                    let part = self.low_part(y, low);
                    Some((
                        Rule::ExtractOfZext,
                        Out::Term(Term::new(OpKind::Zext, [0, 0], w, vec![part])),
                    ))
                }
            }
            OpKind::Sext => {
                let y = self.args[x as usize][0];
                let wy = self.w(y);
                if low + w <= wy {
                    Some((Rule::ExtractOfSext, Out::Term(Term::extract(y, low, w))))
                } else if low >= wy {
                    let sign = self.mk(Term::extract(y, wy - 1, 1), None);
                    Some((
                        Rule::ExtractOfSext,
                        Out::Term(Term::new(OpKind::Replicate, [w, 0], w, vec![sign])),
                    ))
                } else {
                    // Over the edge of the operand: its bits from `low`, then copies of its
                    // sign, which is the top bit of that part.
                    let part = self.low_part(y, low);
                    Some((
                        Rule::ExtractOfSext,
                        Out::Term(Term::new(OpKind::Sext, [0, 0], w, vec![part])),
                    ))
                }
            }
            _ => None,
        }
    }

    /// The bits of `y` from `low` up (`y` itself for `low` 0), for an extract that reaches
    /// over the top of the extension of `y`.
    fn low_part(&mut self, y: u32, low: u32) -> u32 {
        if low == 0 {
            y
        } else {
            let wy = self.w(y);
            self.mk(Term::extract(y, low, wy - low), None)
        }
    }

    /// The bit `n` repeated: the operand of a `replicate`, or `n` itself when it is one bit.
    fn fill_bit(&self, n: u32) -> Option<u32> {
        match self.as_op(n, OpKind::Replicate) {
            Some(r) => Some(r[0]),
            None => (self.w(n) == 1).then_some(n),
        }
    }

    /// Whether the one bit `bit` is the top bit of `lo`: `lo` itself at one bit, or the bit
    /// `y[o + n - 1]` for `lo = y[o +: n]` (with `o` 0 and `n` the width of `y` for `lo = y`).
    fn is_top_bit(&self, bit: u32, lo: u32) -> bool {
        if self.w(bit) != 1 {
            return false;
        }
        let wl = self.w(lo);
        if bit == lo {
            return wl == 1;
        }
        let Some(a) = self.as_op(bit, OpKind::Extract) else {
            return false;
        };
        let at = self.attr[bit as usize][0];
        match self.as_op(lo, OpKind::Extract) {
            Some(b) if a[0] == b[0] => at == self.attr[lo as usize][0] + wl - 1,
            _ => a[0] == lo && at == wl - 1,
        }
    }

    /// `{b, .., b, x}` where `b` is the top bit of `x`: `sext x`, the rest of the concat after
    /// it kept.
    fn concat_sext(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let n = t.args.len();
        let bit = self.fill_bit(*t.args.first()?)?;
        // The leading operands that repeat `bit`; the value is the next one, or, when the
        // copies run to the end, the last copy when it is the one bit itself.
        let k = t
            .args
            .iter()
            .take_while(|a| self.fill_bit(**a) == Some(bit))
            .count();
        let j = if k < n { k } else { k - 1 };
        if j == 0 || !self.is_top_bit(bit, t.args[j]) {
            return None;
        }
        let lo = t.args[j];
        let width: u32 = t.args[..=j].iter().map(|a| self.w(*a)).sum();
        let ext = Term::new(OpKind::Sext, [0, 0], width, vec![lo]);
        if j + 1 == n {
            return Some((Rule::ConcatSext, Out::Term(ext)));
        }
        let mut rest = vec![self.mk(ext, None)];
        rest.extend_from_slice(&t.args[j + 1..]);
        Some((
            Rule::ConcatSext,
            Out::Term(Term::nary(OpKind::Concat, t.width, rest)),
        ))
    }

    fn fold_concat(&mut self, t: &Term) -> Option<(Rule, Out)> {
        if t.args.iter().any(|a| self.vk(*a) == OpKind::Concat) {
            let mut flat: Vec<u32> = Vec::new();
            for a in &t.args {
                match self.as_op(*a, OpKind::Concat) {
                    Some(parts) => flat.extend_from_slice(parts),
                    None => flat.push(*a),
                }
            }
            return Some((
                Rule::ConcatFlatten,
                Out::Term(Term::nary(OpKind::Concat, t.width, flat)),
            ));
        }
        // The top bit of a value repeated above it is the sign extension of the value, the way
        // RTL writes `{{k{x[n-1]}}, x}`: `sext x`, which states the extension. The value may be
        // a part `x[o +: n]` (its top bit is `x[o+n-1]`, an arithmetic shift right), and the
        // copies may be several operands.
        if let Some(r) = self.concat_sext(t) {
            return Some(r);
        }
        // Two neighbours that are adjacent extracts of one value: the upper one starts where the
        // lower one ends.
        for i in 0..t.args.len() - 1 {
            let (hi, lo) = (t.args[i], t.args[i + 1]);
            let (Some(a), Some(b)) = (
                self.as_op(hi, OpKind::Extract),
                self.as_op(lo, OpKind::Extract),
            ) else {
                continue;
            };
            if a[0] != b[0] || self.attr[hi as usize][0] != self.attr[lo as usize][0] + self.w(lo) {
                continue;
            }
            let joined = self.mk(
                Term::extract(a[0], self.attr[lo as usize][0], self.w(hi) + self.w(lo)),
                None,
            );
            let mut rest = t.args[..i].to_vec();
            rest.push(joined);
            rest.extend_from_slice(&t.args[i + 2..]);
            return Some((
                Rule::ConcatAdjacent,
                Self::left(OpKind::Concat, t.width, rest, zeros(t.width)),
            ));
        }
        None
    }

    fn fold_mux(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let (s, a, b) = (t.args[0], t.args[1], t.args[2]);
        if a == b {
            return Some((Rule::MuxSame, Out::Node(a)));
        }
        if t.width == 1 && self.is_ones(a) && self.is_zero(b) {
            return Some((Rule::MuxBool, Out::Node(s)));
        }
        if t.width == 1 && self.is_zero(a) && self.is_ones(b) {
            return Some((Rule::MuxNotBool, Out::Term(Term::not(1, s))));
        }
        if let Some(x) = self.not_of(s) {
            return Some((
                Rule::MuxNotSelect,
                Out::Term(Term::nary(OpKind::Mux, t.width, vec![x, b, a])),
            ));
        }
        if let Some(m) = self.as_op(a, OpKind::Mux)
            && m[0] == s
        {
            let inner = m[1];
            return Some((
                Rule::MuxNested,
                Out::Term(Term::nary(OpKind::Mux, t.width, vec![s, inner, b])),
            ));
        }
        if let Some(m) = self.as_op(b, OpKind::Mux)
            && m[0] == s
        {
            let inner = m[2];
            return Some((
                Rule::MuxNested,
                Out::Term(Term::nary(OpKind::Mux, t.width, vec![s, a, inner])),
            ));
        }
        if let Some(hit) = self.min_max(t) {
            return Some(hit);
        }
        // A free value that only this select reads takes the value of the other arm.
        if self.opts.has(FoldFlag::NoUndefArm) && !self.mutated(FoldMutation::UndefOn) {
            return None;
        }
        let free = |g: &FoldGraph, n: u32| {
            g.kind[n as usize] == OpKind::Undef && g.readers[n as usize] == 1
        };
        if free(self, a) {
            return Some((Rule::UndefArm, Out::Node(b)));
        }
        free(self, b).then_some((Rule::UndefArm, Out::Node(a)))
    }

    fn fold_onehot(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let Some(c) = self.cb(t.args[0]) else {
            return self.fold_onehot_bits(t);
        };
        let set: Vec<u32> = (0..c.width()).filter(|i| c.bit(*i)).collect();
        if let [i] = set[..] {
            return Some((Rule::OnehotConst, Out::Node(t.args[1 + i as usize])));
        }
        None
    }

    /// A `onehot_mux` whose select is a `concat` of one-bit values, bit `k` the operand `k`
    /// from the right. Both rules are equalities, never a refinement of an `undef` (that is
    /// `refine_undef`), and they read the decode of the select (`decode.rs`). "Equality" is as
    /// the other rules have it: it holds when a free value has one value for all its readers (an
    /// `undef` that the select gives is one value per op), so a free value may be read by two
    /// users in the new form where it had two separate values before.
    ///
    /// - [`Rule::OnehotPair`]: two values under bits that are one the `not` of the other, or
    ///   under a select proved exclusive and total (exactly one bit always set), are a `mux` on
    ///   the `or` of the bits of the first value. The op never gives `undef`.
    /// - [`Rule::OnehotSame`]: entries with one value are one entry whose bit is the `or` of
    ///   theirs, when the select is proved exclusive (no two bits set together): a select bit set
    ///   is then the one bit of the group, so the value is the same and both sides are `undef`
    ///   where no bit is set. When all entries have one value the result is that value, and the
    ///   select must also be proved total (a bit is always set), else the op gives `undef` where
    ///   none is. A select that is not proved, such as the raw conditions of a `unique`, keeps its
    ///   op: an overlap there is `undef` and stays so.
    fn fold_onehot_bits(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let parts = self.as_op(t.args[0], OpKind::Concat)?.to_vec();
        let data = &t.args[1..];
        let n = data.len();
        if parts.len() != n || parts.iter().any(|p| self.w(*p) != 1) {
            return None;
        }
        // The bit of entry `k`.
        let bit = |k: usize| parts[n - 1 - k];
        let mut at: BTreeMap<u32, usize> = BTreeMap::new();
        let mut groups: Vec<(u32, Vec<u32>)> = Vec::with_capacity(n);
        for (k, d) in data.iter().enumerate() {
            if let Some(g) = at.get(d) {
                groups[*g].1.push(bit(k));
            } else {
                at.insert(*d, groups.len());
                groups.push((*d, vec![bit(k)]));
            }
        }
        let proved = decode(self, t.args[0]);
        // Two values under a select with exactly one bit always set: the bit of the second is
        // the `not` of the bit of the first, a `mux` on the `or` of the bits of the first.
        let complementary =
            n == 2 && (self.not_of(bit(0)) == Some(bit(1)) || self.not_of(bit(1)) == Some(bit(0)));
        if groups.len() == 2 && ((proved.exclusive && proved.total) || complementary) {
            let first = match groups[0].1[..] {
                [one] => one,
                _ => self.mk(Term::nary(OpKind::Or, 1, groups[0].1.clone()), None),
            };
            let (d0, d1) = if self.mutated(FoldMutation::OnehotPairSwap) {
                (groups[1].0, groups[0].0)
            } else {
                (groups[0].0, groups[1].0)
            };
            return Some((
                Rule::OnehotPair,
                Out::Term(Term::nary(OpKind::Mux, t.width, vec![first, d0, d1])),
            ));
        }
        if groups.len() == n {
            return None;
        }
        let unproved = self.mutated(FoldMutation::OnehotSameUnproved);
        if !(proved.exclusive || unproved) {
            return None;
        }
        if let [(d, _)] = groups[..] {
            return (proved.total || unproved).then_some((Rule::OnehotSame, Out::Node(d)));
        }
        let mut bits = Vec::with_capacity(groups.len());
        for (_, g) in groups.iter().rev() {
            bits.push(match g[..] {
                [one] => one,
                _ if self.mutated(FoldMutation::OnehotSameFirst) => g[0],
                _ => self.mk(Term::nary(OpKind::Or, 1, g.clone()), None),
            });
        }
        let width = u32::try_from(bits.len()).ok()?;
        let sel = self.mk(Term::nary(OpKind::Concat, width, bits), None);
        let mut args = vec![sel];
        args.extend(groups.iter().map(|g| g.0));
        Some((
            Rule::OnehotSame,
            Out::Term(Term::nary(OpKind::OnehotMux, t.width, args)),
        ))
    }

    fn fold_icmp(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let (a, b) = (t.args[0], t.args[1]);
        let pred = Pred::from_code(t.attr[0])?;
        if let Some(hit) = self.canonical_predicate(pred, a, b) {
            return Some(hit);
        }
        if a == b {
            let v = u64::from(pred == Pred::Eq);
            return Some((
                Rule::CmpSelf,
                Out::Const(Bits::from_u64(1, v).unwrap_or_else(|_| zeros(1))),
            ));
        }
        match pred {
            Pred::Ult => self.fold_ult(a, b),
            Pred::Slt => {
                let w = self.w(a);
                (self.is_zero(b) && w > 0)
                    .then(|| (Rule::SltZero, Out::Term(Term::extract(a, w - 1, 1))))
            }
            Pred::Eq => self.fold_eq(a, b).or_else(|| self.add_eq(a, b)),
            _ => None,
        }
    }

    /// `ne`, `ugt`, `uge`, `ule`, `sgt`, `sge` and `sle` as `eq`, `ult` or `slt`, swapped or
    /// complemented.
    fn canonical_predicate(&mut self, pred: Pred, a: u32, b: u32) -> Option<(Rule, Out)> {
        let (rule, p, x, y, neg) = match pred {
            Pred::Ne => (Rule::PredNe, Pred::Eq, a, b, true),
            Pred::Ugt => (Rule::PredUgt, Pred::Ult, b, a, false),
            Pred::Uge => (Rule::PredUge, Pred::Ult, a, b, true),
            Pred::Ule => (Rule::PredUle, Pred::Ult, b, a, true),
            Pred::Sgt => (Rule::PredSgt, Pred::Slt, b, a, false),
            Pred::Sge => (Rule::PredSge, Pred::Slt, a, b, true),
            Pred::Sle => (Rule::PredSle, Pred::Slt, b, a, true),
            Pred::Eq | Pred::Ult | Pred::Slt => return None,
        };
        let c = self.mk(Term::icmp(p, x, y), None);
        let out = if neg {
            Out::Term(Term::not(1, c))
        } else {
            Out::Node(c)
        };
        Some((rule, out))
    }

    /// `ult(a, b)` against a constant bound.
    fn fold_ult(&mut self, a: u32, b: u32) -> Option<(Rule, Out)> {
        let w = self.w(a);
        if self.is_zero(b) {
            return Some((Rule::UltZero, Out::Const(zeros(1))));
        }
        if self.is_ones(a) {
            return Some((Rule::OnesUlt, Out::Const(zeros(1))));
        }
        if self.is_zero(a) {
            let z = self.konst(zeros(w));
            let e = self.mk(Term::icmp(Pred::Eq, b, z), None);
            return Some((Rule::ZeroUlt, Out::Term(Term::not(1, e))));
        }
        if self.is_value(b, 1) {
            let z = self.konst(zeros(w));
            return Some((Rule::UltOne, Out::Term(Term::icmp(Pred::Eq, a, z))));
        }
        if self.is_ones(b) {
            let e = self.mk(Term::icmp(Pred::Eq, a, b), None);
            return Some((Rule::UltOnes, Out::Term(Term::not(1, e))));
        }
        self.add_ult(a, b)
    }

    /// `eq` of a zero extension or a concat with a constant.
    fn fold_eq(&mut self, a: u32, b: u32) -> Option<(Rule, Out)> {
        let (x, c) = if self.cb(b).is_some() { (a, b) } else { (b, a) };
        let cv = self.cb(c)?.clone();
        if let Some(y) = self.as_op(x, OpKind::Zext).map(|p| p[0]) {
            let wy = self.w(y);
            if (wy..cv.width()).any(|i| cv.bit(i)) {
                return Some((Rule::EqZext, Out::Const(zeros(1))));
            }
            let low = self.konst(bits_range(&cv, 0, wy));
            return Some((Rule::EqZext, Out::Term(Term::icmp(Pred::Eq, y, low))));
        }
        let parts = self.as_op(x, OpKind::Concat).map(<[u32]>::to_vec)?;
        let mut eqs = Vec::with_capacity(parts.len());
        let mut off = 0u32;
        for p in parts.iter().rev() {
            let wp = self.w(*p);
            let piece = self.konst(bits_range(&cv, off, wp));
            eqs.push(self.mk(Term::icmp(Pred::Eq, *p, piece), None));
            off += wp;
        }
        eqs.reverse();
        Some((Rule::EqConcat, Out::Term(Term::nary(OpKind::And, 1, eqs))))
    }
}
