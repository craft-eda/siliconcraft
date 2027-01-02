//! Bit-blasting of the model IR into an AIG.
//!
//! Two encodings: [`Encoding::Dual`] gives every bit a value literal and an x literal (the
//! gold side, IEEE 1800 four-state semantics); [`Encoding::Two`] gives every bit a value
//! literal only (the implementation side, where the x literal is `Lit::FALSE`).
//!
//! [`comb`] blasts the combinational nodes of one module in dependency order and sends each op
//! to [`logic`], [`arith`] or [`tristate`]. The blasters raise no diagnostic codes: a failure is
//! a [`Refusal`] that the caller maps to a code.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::fmt;

use craft_api::diag::Diagnostic;

use crate::aig::{AigBuilder, Lit};
use crate::codes::{EQV0311, EQV0313, EQV0333};
use crate::ir::{Bit4, Module, Op, SigId};
use crate::rules::Rules;

pub mod arith;
pub mod fill;
pub mod fuse;
pub mod logic;
pub mod mul;
pub mod tristate;

/// How a bit is encoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    /// Value rail and x rail.
    Dual,
    /// Value rail only.
    Two,
}

/// One bit: its value literal and its x literal. In [`Encoding::Two`] `x` is `Lit::FALSE`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct XLit {
    /// The value rail.
    pub v: Lit,
    /// The x rail: true when the bit is unknown.
    pub x: Lit,
}

impl XLit {
    /// A bit that is never x.
    #[must_use]
    pub fn defined(v: Lit) -> XLit {
        XLit { v, x: Lit::FALSE }
    }
}

/// The blasted signals of a module, bit 0 first.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Blasted {
    /// The bits of every signal that has a value, by signal.
    pub sigs: BTreeMap<SigId, Vec<XLit>>,
    /// The drive of the bits of every signal that a three-state driver drives, or that is a
    /// copy, a concatenation or a slice of such signals: per bit, `v` is 1 when the bit is
    /// driven and `x` is 1 when it is unknown whether it is (see [`tristate`]). A signal with
    /// no entry is driven in every bit. In the two-valued encoding `x` is `Lit::FALSE`.
    pub drives: BTreeMap<SigId, Vec<XLit>>,
}

/// Why a module could not be blasted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// A blaster or the caller is not ready for the case: a bug or a missing piece, never a
    /// property of the design.
    Internal {
        /// The part that gave up: `comb`, `logic`, `arith` or `tristate`.
        stage: &'static str,
        /// What happened.
        message: String,
    },
    /// An operand of real logic may be z: IEEE 1364.1-2002 5.5 allows a z only as a primary
    /// that infers a three-state driver ([`Op::Tristate`]) or, as a wildcard, in a label or a
    /// pattern. The caller raises [`crate::codes::EQV0311`].
    ZOperand {
        /// The position of the node in [`Module::nodes`].
        node: usize,
        /// The op, by name.
        op: String,
        /// The position of the operand.
        operand: usize,
        /// The lowest bit of the operand that may be z.
        bit: u32,
    },
    /// A bit of a select label that a constant x or z reaches is not covered by the wildcard
    /// mask of its item (IEEE 1364.1-2002 5.5). A label bit that is x at run time is not
    /// refused: it is an unknown 0 or 1. The caller raises [`crate::codes::EQV0311`].
    LabelXz {
        /// The position of the node in [`Module::nodes`].
        node: usize,
        /// The position of the item.
        item: usize,
        /// The lowest bit of the label that is x or z.
        bit: u32,
    },
    /// An operand of [`Op::Resolve`] is not a three-state net: the net has a three-state driver
    /// and a plain driver. The caller raises [`crate::codes::EQV0333`].
    PlainDriver {
        /// The position of the node in [`Module::nodes`].
        node: usize,
        /// The position of the driver that is not a three-state net.
        operand: usize,
    },
    /// A select with wildcard labels has a group of labels that may overlap, and the group
    /// tests more possibly-x selector bits than the blaster enumerates and has more sets of labels
    /// that overlap than it counts by. The caller raises [`crate::codes::EQV0313`].
    SelectTooWide {
        /// The position of the node in [`Module::nodes`].
        node: usize,
        /// The number of labels in the group.
        labels: usize,
        /// The number of possibly-x selector bits that the group tests.
        bits: usize,
        /// The most bits the blaster enumerates.
        limit: usize,
        /// The most sets of labels that the blaster counts by.
        sets: usize,
    },
}

impl Refusal {
    /// An internal refusal of a stage.
    #[must_use]
    pub fn internal(stage: &'static str, message: impl Into<String>) -> Refusal {
        Refusal::Internal {
            stage,
            message: message.into(),
        }
    }
}

impl Refusal {
    /// The refusal with the position of its node, for the kinds that name one and that a
    /// blaster of one op cannot know.
    #[must_use]
    pub fn at_node(self, at: usize) -> Refusal {
        match self {
            Refusal::SelectTooWide {
                labels,
                bits,
                limit,
                sets,
                ..
            } => Refusal::SelectTooWide {
                node: at,
                labels,
                bits,
                limit,
                sets,
            },
            other => other,
        }
    }
}

impl Refusal {
    /// The diagnostic of a refusal that is a property of the design, for the module `module`:
    /// [`crate::codes::EQV0311`] for [`Refusal::ZOperand`] and [`Refusal::LabelXz`],
    /// [`crate::codes::EQV0313`] for [`Refusal::SelectTooWide`] and
    /// [`crate::codes::EQV0333`] for [`Refusal::PlainDriver`]. The message is the module and
    /// the text of the refusal. [`Refusal::Internal`] is a bug or a missing piece, not a
    /// property of the design, so it has no diagnostic. This is the only place that maps a
    /// refusal to a code.
    #[must_use]
    pub fn diagnostic(&self, module: &str) -> Option<Diagnostic> {
        let code = match self {
            Refusal::Internal { .. } => return None,
            Refusal::ZOperand { .. } | Refusal::LabelXz { .. } => EQV0311,
            Refusal::SelectTooWide { .. } => EQV0313,
            Refusal::PlainDriver { .. } => EQV0333,
        };
        Some(Diagnostic::new(code, format!("module `{module}`: {self}")))
    }

    /// The text of the refusal when `label` names the node it is about. [`fmt::Display`] uses the
    /// position of the node in the module that was blasted; a caller that has the node in a
    /// larger design passes its own label.
    #[must_use]
    pub fn describe(&self, label: &str) -> String {
        match self {
            Refusal::Internal { stage, message } => {
                format!("internal refusal in {stage}: {message}")
            }
            Refusal::ZOperand { operand, bit, .. } => {
                format!("{label} has an operand {operand} that may be z at bit {bit}")
            }
            Refusal::LabelXz { item, bit, .. } => format!(
                "{label} has a label {item} with an x or z at bit {bit} that no wildcard covers"
            ),
            Refusal::PlainDriver { operand, .. } => format!(
                "{label} resolves the drivers of a net, but driver {operand} is not a \
                 three-state driver"
            ),
            Refusal::SelectTooWide {
                labels,
                bits,
                limit,
                sets,
                ..
            } => format!(
                "{label} has a group of {labels} overlapping wildcard labels that test {bits} \
                 possibly-x selector bits, more than the limit of {limit}, and that make more \
                 than {sets} sets of overlapping labels"
            ),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Refusal::Internal { .. } => String::new(),
            Refusal::ZOperand { node, op, .. } => format!("node {node} ({op})"),
            Refusal::LabelXz { node, .. } | Refusal::SelectTooWide { node, .. } => {
                format!("node {node} (Select)")
            }
            Refusal::PlainDriver { node, .. } => format!("node {node} (Resolve)"),
        };
        f.write_str(&self.describe(&label))
    }
}

impl std::error::Error for Refusal {}

/// Which blaster handles an op.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpClass {
    /// Bitwise, reduction, logical, comparison by equality, shifts, structural and selection
    /// ops, and constants and free values: [`logic`].
    Logic,
    /// Addition, subtraction, multiplication, division and ordering comparisons: [`arith`].
    Arith,
    /// Tristate drivers and the resolution of several: [`tristate`].
    Tristate,
}

impl OpClass {
    /// The blaster of an op.
    #[must_use]
    pub fn of(op: &Op) -> OpClass {
        match op {
            Op::Add
            | Op::Sub
            | Op::Neg
            | Op::Mul
            | Op::Div { .. }
            | Op::Mod { .. }
            | Op::Lt { .. }
            | Op::Le { .. }
            | Op::Gt { .. }
            | Op::Ge { .. } => OpClass::Arith,
            Op::Tristate { .. } | Op::Resolve | Op::Undriven => OpClass::Tristate,
            _ => OpClass::Logic,
        }
    }
}

/// Blasts the combinational nodes of `m`.
///
/// `inputs` holds the bits of every signal that the nodes read but no node drives: input ports,
/// register and latch outputs, gated clocks and instance outputs. The nodes are blasted in
/// dependency order, the lowest node index first among the ready ones, so the AIG does not
/// depend on any map order.
///
/// `design_has_z` is [`crate::ir::Model::has_z_source`] of the whole design. When it is true,
/// or the module has a z source of its own, every input counts as possibly z (all bits): a z
/// can enter a module through a port, a register or an instance, and no caller tracks it yet.
/// [`comb_z`] is the precise form.
///
/// # Errors
///
/// A [`Refusal`] when a signal has no value, the nodes have a loop (the verifier rules both
/// out) or a blaster is not ready for an op, [`Refusal::ZOperand`] when an operand of real
/// logic may be z, [`Refusal::LabelXz`] for a constant x or z in a label bit that no wildcard covers, and
/// [`Refusal::SelectTooWide`] for a group of overlapping wildcard labels that tests too many
/// possibly-x selector bits.
pub fn comb(
    m: &Module,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
    inputs: &BTreeMap<SigId, Vec<XLit>>,
    design_has_z: bool,
) -> Result<Blasted, Refusal> {
    comb_inner(
        m,
        enc,
        *rules,
        aig,
        inputs,
        &BTreeMap::new(),
        design_has_z || m.has_z_source(),
        None,
        None,
        None,
    )
    .map(|(b, _)| b)
}

/// As [`comb_z`], and also returns the bits of every signal that may be z, so that the caller can
/// check the signals that it reads as logic itself (the controls of a register).
///
/// # Errors
///
/// As [`comb`].
pub fn comb_with_z(
    m: &Module,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
    inputs: &BTreeMap<SigId, Vec<XLit>>,
    input_z: &BTreeMap<SigId, Vec<bool>>,
) -> Result<(Blasted, BTreeMap<SigId, Vec<bool>>), Refusal> {
    comb_inner(
        m, enc, *rules, aig, inputs, input_z, false, None, None, None,
    )
}

/// As [`comb_with_z`], with the sums of [`comb_fused`] and the undefined bits of [`fill`]. With `keep`
/// the result has the bits of `inputs` and of the signals in `keep` only: those of any other signal are
/// freed when the last node has read them ([`Readers`]).
#[allow(
    clippy::too_many_arguments,
    reason = "the state that the one caller, the encoder, chooses"
)]
pub(crate) fn comb_encoded(
    m: &Module,
    enc: Encoding,
    rules: Rules,
    aig: &mut AigBuilder,
    inputs: &BTreeMap<SigId, Vec<XLit>>,
    input_z: &BTreeMap<SigId, Vec<bool>>,
    fuse: Option<&[SigId]>,
    fills: Option<&mut fill::Fills>,
    keep: Option<&[SigId]>,
) -> Result<(Blasted, BTreeMap<SigId, Vec<bool>>), Refusal> {
    comb_inner(
        m, enc, rules, aig, inputs, input_z, false, fuse, fills, keep,
    )
}

/// As [`comb`], and builds the sums that `Rules::fuse_sums` says as counter trees (see
/// [`fuse`]): the signals inside a tree get no value. `external` lists the signals that
/// something outside the nodes of `m` reads (the caller's registers, ports, cell pins and so
/// on): they are never inside a tree. The registers, latches, clock gates, instances and ports
/// that `m` has itself count too, and so does a signal that nothing reads: it is a result.
///
/// # Errors
///
/// As [`comb`].
pub fn comb_fused(
    m: &Module,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
    inputs: &BTreeMap<SigId, Vec<XLit>>,
    external: &[SigId],
) -> Result<Blasted, Refusal> {
    comb_inner(
        m,
        enc,
        *rules,
        aig,
        inputs,
        &BTreeMap::new(),
        m.has_z_source(),
        Some(&[external, &fuse::results(m)].concat()),
        None,
        None,
    )
    .map(|(b, _)| b)
}

/// The precise form of [`comb`]: `input_z` holds the bits of the inputs that may be z (bit 0
/// first; a missing entry or bit means the bit is never z). Nothing is assumed beyond it, so
/// the caller must know every z source that reaches the module. A z constant or a tristate
/// node inside the module is tracked through the nodes.
///
/// # Errors
///
/// As [`comb`].
pub fn comb_z(
    m: &Module,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
    inputs: &BTreeMap<SigId, Vec<XLit>>,
    input_z: &BTreeMap<SigId, Vec<bool>>,
) -> Result<Blasted, Refusal> {
    comb_inner(
        m, enc, *rules, aig, inputs, input_z, false, None, None, None,
    )
    .map(|(b, _)| b)
}

/// The nodes that have still to read each signal, for the signals that are freed after the last one.
///
/// Memory: 4 bytes for each signal, and the bits that are live at once instead of those of the whole
/// design. A write of one element of an array makes a copy of the array, so an array of `n` elements that is
/// written in a loop has `n` copies, of which one is live.
///
/// A signal that is freed has no entry, and a node that reads a signal without one is refused, as is a
/// caller that asks for one: a wrong count is an error and never a value.
struct Readers {
    /// By signal: the operands that are still to be read; [`Readers::KEPT`] for one that stays.
    left: Vec<u32>,
}

impl Readers {
    const KEPT: u32 = u32::MAX;

    /// `reads` gives the operands of a node. The signals in `keep` stay, and those that [`fill`] reads for the
    /// place of an undefined bit after their own readers: an index that is compared with a constant.
    fn new(m: &Module, keep: &[SigId], reads: impl Fn(usize) -> Vec<SigId>) -> Readers {
        let mut left = vec![0u32; m.sigs.len()];
        for (i, n) in m.nodes.iter().enumerate() {
            for s in reads(i) {
                if let Some(k) = left.get_mut(s.index()) {
                    *k = k.saturating_add(1);
                }
            }
            if let (Op::Eq, Some(s)) = (&n.op, n.args.first())
                && let Some(k) = left.get_mut(s.index())
            {
                *k = Readers::KEPT;
            }
        }
        for s in keep {
            if let Some(k) = left.get_mut(s.index()) {
                *k = Readers::KEPT;
            }
        }
        Readers { left }
    }

    /// Counts one operand as read. Whether nothing reads the signal any more.
    fn read(&mut self, s: SigId) -> bool {
        match self.left.get_mut(s.index()) {
            Some(k) if *k != Readers::KEPT => {
                *k = k.saturating_sub(1);
                *k == 0
            }
            _ => false,
        }
    }

    /// Whether nothing reads the signal at all.
    fn is_unread(&self, s: SigId) -> bool {
        self.left.get(s.index()) == Some(&0)
    }
}

/// Which bits of a signal may be z, are a constant x or z, and come from a three-state driver. The data of a
/// conditional, select or dynamic slice may not read the last ones, as the drive would be lost.
struct Taints {
    z: Vec<bool>,
    unknown: Vec<bool>,
    driver: Vec<bool>,
}

impl Taints {
    /// Those of the result of `n`, `width` bits wide, from the bits of its operands that may be z, that are a
    /// constant x or z, and that come from a driver.
    fn new(
        n: &crate::ir::Node,
        [z, unknown, driver]: [&[Vec<bool>]; 3],
        width: u32,
        rules: Rules,
    ) -> Taints {
        // A constant label bit: only wiring keeps it constant. The data of a conditional, a
        // select or a dynamic slice is a value chosen at run time, so an x there is an unknown
        // label bit (the semantics page), not a constant one.
        let is_choice = matches!(
            n.op,
            Op::Mux { .. } | Op::Select { .. } | Op::DynSlice { .. }
        );
        let is_x = |b| matches!(b, Bit4::X | Bit4::Z);
        Taints {
            driver: taint(&n.op, driver, width, |_| false, true),
            z: taint(&n.op, z, width, |b| b == Bit4::Z, true),
            unknown: if is_choice || drops_label_taint(rules) {
                Vec::new()
            } else {
                taint(&n.op, unknown, width, is_x, false)
            },
        }
    }
}

/// What is known about the signals that have bits.
#[derive(Default)]
struct Signals {
    values: BTreeMap<SigId, Vec<XLit>>,
    /// See [`Taints`].
    zmap: BTreeMap<SigId, Vec<bool>>,
    umap: BTreeMap<SigId, Vec<bool>>,
    tmap: BTreeMap<SigId, Vec<bool>>,
    drives: BTreeMap<SigId, Vec<XLit>>,
}

/// The widest result of wiring that is made at once.
const NARROW: u32 = 256;
/// A slice is made at once when its operand is at least so many times as wide: it is the smaller one to keep.
const PART: u32 = 64;

/// Whether `n` is wiring whose bits are made when a node reads them ([`Signals::make`]).
///
/// The bits of a concatenation, a replication, a slice and an extension are those of the operands, and no gate is
/// made for them. So the graph is the same whenever they are made, and one that is made late takes no memory
/// before. The writes of `n` elements of an array in a loop are `n` concatenations as wide as the array, and
/// all of them can be made before the first choice that reads one.
fn is_late(m: &Module, n: &crate::ir::Node) -> bool {
    let width = |s: SigId| m.sigs.get(s.index()).map_or(0, |s| s.width);
    let w = width(n.out);
    match n.op {
        Op::Concat | Op::Repl(_) | Op::Ext { .. } => w > NARROW,
        Op::Slice { .. } => {
            let from = n.args.first().map_or(0, |a| width(*a));
            w > NARROW && from / w.max(1) < PART
        }
        _ => false,
    }
}

impl Signals {
    fn insert(&mut self, s: SigId, bits: Vec<XLit>, t: Taints) {
        self.values.insert(s, bits);
        self.zmap.insert(s, t.z);
        self.umap.insert(s, t.unknown);
        self.tmap.insert(s, t.driver);
    }

    /// What [`Taints::new`] gives for a slice, from the bits that it takes: `None` for any other node.
    /// The registers of a memory are a slice of its next value for each row, and the readers of a row a
    /// slice of its value, so a copy of the operand for each slice would cost rows times bits. A slice is wiring: it
    /// may read a z, an x and a drive, so there is nothing to check.
    fn taints_of_slice(&self, n: &crate::ir::Node, rules: Rules) -> Option<Taints> {
        let (Op::Slice { lo, width }, [from]) = (&n.op, &n.args[..]) else {
            return None;
        };
        let of = |map: &BTreeMap<SigId, Vec<bool>>| -> Vec<bool> {
            let bits = map.get(from).and_then(|b| b.get(*lo as usize..));
            let mut bits: Vec<bool> = { bits.unwrap_or_default().iter().copied() }
                .take(*width as usize)
                .collect();
            bits.resize(*width as usize, false);
            bits
        };
        Some(Taints {
            z: of(&self.zmap),
            unknown: if drops_label_taint(rules) {
                Vec::new()
            } else {
                of(&self.umap)
            },
            driver: of(&self.tmap),
        })
    }

    /// Frees the result `s` of a node. An input stays.
    fn free(&mut self, s: SigId, def: &BTreeMap<SigId, usize>) {
        if !def.contains_key(&s) {
            return;
        }
        self.values.remove(&s);
        self.umap.remove(&s);
        self.tmap.remove(&s);
        self.drives.remove(&s);
        // No entry means the same as one without a z.
        if self.zmap.get(&s).is_some_and(|z| !z.contains(&true)) {
            self.zmap.remove(&s);
        }
    }

    /// Makes the bits of signal `s` when it is late wiring ([`is_late`]) without them, and of the wiring that it
    /// reads.
    ///
    /// # Errors
    /// [`Refusal::Internal`] when another node had to be made for it, and when it adds to the graph.
    fn make(
        &mut self,
        s: SigId,
        (m, def): (&Module, &BTreeMap<SigId, usize>),
        (enc, rules): (Encoding, Rules),
        readers: &mut Option<Readers>,
        aig: &mut AigBuilder,
    ) -> Result<(), Refusal> {
        let mut stack = vec![s];
        while let Some(&s) = stack.last() {
            if self.values.contains_key(&s) {
                stack.pop();
                continue;
            }
            let n = def.get(&s).map(|i| &m.nodes[*i]);
            let n = n.filter(|n| is_late(m, n)).ok_or_else(|| {
                Refusal::internal("comb", format!("sig {} has no bits when it is read", s.0))
            })?;
            let open = |a: &&SigId| !self.values.contains_key(a);
            let len = stack.len();
            stack.extend(n.args.iter().filter(open));
            if stack.len() > len {
                continue;
            }
            stack.pop();
            let width = m.sigs.get(s.index()).map_or(0, |s| s.width);
            let args: Vec<&[XLit]> = n.args.iter().map(|a| &self.values[a][..]).collect();
            let before = aig.num_vars();
            let bits = logic::blast(&n.op, &args, width, enc, &rules, aig)?;
            if aig.num_vars() != before {
                let text = format!("the wiring of sig {} made a gate", s.0);
                return Err(Refusal::internal("comb", text));
            }
            let of = |map: &BTreeMap<SigId, Vec<bool>>| -> Vec<Vec<bool>> {
                n.args.iter().map(|a| bits_of(m, map, *a)).collect()
            };
            let taints = [of(&self.zmap), of(&self.umap), of(&self.tmap)];
            let taints = Taints::new(n, [&taints[0], &taints[1], &taints[2]], width, rules);
            if let Some(d) = drive_through(&n.op, &n.args, &self.values, &self.drives, width) {
                self.drives.insert(s, d);
            }
            self.insert(s, bits, taints);
            if let Some(r) = readers {
                for a in &n.args {
                    if r.read(*a) {
                        self.free(*a, def);
                    }
                }
            }
        }
        Ok(())
    }
}

#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "one pass over the nodes, with the state the callers choose"
)]
fn comb_inner(
    m: &Module,
    enc: Encoding,
    rules: Rules,
    aig: &mut AigBuilder,
    inputs: &BTreeMap<SigId, Vec<XLit>>,
    input_z: &BTreeMap<SigId, Vec<bool>>,
    z_source: bool,
    fuse: Option<&[SigId]>,
    mut fills: Option<&mut fill::Fills>,
    keep: Option<&[SigId]>,
) -> Result<(Blasted, BTreeMap<SigId, Vec<bool>>), Refusal> {
    let values: BTreeMap<SigId, Vec<XLit>> = inputs.clone();
    let mut def: BTreeMap<SigId, usize> = BTreeMap::new();
    for (i, n) in m.nodes.iter().enumerate() {
        if def.insert(n.out, i).is_some() {
            return Err(Refusal::internal(
                "comb",
                format!("sig {} is driven by two nodes", n.out.0),
            ));
        }
    }
    let fuse_plan = match fuse {
        Some(external) if rules.fuse_sums() => fuse::plan(m, external, rules),
        _ => fuse::Plan::default(),
    };
    let eff: BTreeMap<usize, crate::ir::Node> = fuse_plan
        .roots
        .iter()
        .map(|(i, f)| (*i, fuse::root_node(m, *i, f)))
        .collect();
    let reads = |i: usize| -> Vec<SigId> {
        if fuse_plan.inner.contains(&i) {
            return Vec::new();
        }
        let n = eff.get(&i).unwrap_or(&m.nodes[i]);
        let mut r = n.args.clone();
        if let Op::Tristate { en, d } = n.op {
            r.push(en);
            r.push(d);
        }
        r
    };
    let mut waiting = vec![0usize; m.nodes.len()];
    let mut users: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut queue = BinaryHeap::new();
    for (i, count) in waiting.iter_mut().enumerate() {
        for s in reads(i) {
            if let Some(&j) = def.get(&s) {
                *count += 1;
                users.entry(j).or_default().push(i);
            } else if !values.contains_key(&s) {
                return Err(Refusal::internal(
                    "comb",
                    format!("sig {} has no value for node {i}", s.0),
                ));
            }
        }
        if *count == 0 {
            queue.push(Reverse(i));
        }
    }
    let mut sigs = Signals {
        values,
        ..Signals::default()
    };
    for (s, bits) in inputs {
        let mut z = input_z.get(s).cloned().unwrap_or_default();
        z.resize(bits.len(), false);
        if z_source {
            z = vec![true; bits.len()];
        }
        sigs.zmap.insert(*s, z);
    }
    let mut dividers = arith::DivCache::default();
    let mut readers = keep.map(|k| Readers::new(m, k, reads));
    // The nodes whose turn has come, in the order of the graph.
    let mut passed = vec![false; m.nodes.len()];
    let mut done = 0usize;
    while let Some(Reverse(i)) = queue.pop() {
        if fuse_plan.inner.contains(&i) {
            done += 1;
            for &u in users.get(&i).map(Vec::as_slice).unwrap_or_default() {
                waiting[u] -= 1;
                if waiting[u] == 0 {
                    queue.push(Reverse(u));
                }
            }
            continue;
        }
        let n = eff.get(&i).unwrap_or(&m.nodes[i]);
        passed[i] = true;
        if readers.is_some() && is_late(m, n) {
            done += 1;
            for &u in users.get(&i).map(Vec::as_slice).unwrap_or_default() {
                waiting[u] -= 1;
                if waiting[u] == 0 {
                    queue.push(Reverse(u));
                }
            }
            continue;
        }
        let own = reads(i);
        for s in &own {
            sigs.make(*s, (m, &def), (enc, rules), &mut readers, aig)?;
        }
        let arms = match fills.as_deref_mut() {
            Some(f) => {
                let around = fill::Around {
                    module: m,
                    def: &def,
                    users: &users,
                    values: &sigs.values,
                    passed: &passed,
                };
                f.arms(&around, i, n, aig)
            }
            None => BTreeMap::new(),
        };
        let mut args: Vec<&[XLit]> = Vec::with_capacity(own.len());
        for (k, s) in own.iter().enumerate() {
            let bits = arms.get(&k).or_else(|| sigs.values.get(s)).ok_or_else(|| {
                Refusal::internal("comb", format!("sig {} was freed before node {i}", s.0))
            })?;
            args.push(bits);
        }
        let width = m.sigs.get(n.out.index()).map_or(0, |s| s.width);
        let taints = if let Some(taints) = sigs.taints_of_slice(n, rules) {
            taints
        } else {
            let of = |map: &BTreeMap<SigId, Vec<bool>>| -> Vec<Vec<bool>> {
                n.args.iter().map(|a| bits_of(m, map, *a)).collect()
            };
            let (arg_z, arg_u, arg_t) = (of(&sigs.zmap), of(&sigs.umap), of(&sigs.tmap));
            check_x_z_use(i, n, &arg_z, &arg_u)?;
            check_drive_use(i, n, &arg_t)?;
            Taints::new(n, [&arg_z, &arg_u, &arg_t], width, rules)
        };
        let mut bits = match OpClass::of(&n.op) {
            _ if fuse_plan.roots.contains_key(&i) => fuse::blast(
                &fuse_plan.roots[&i],
                &args,
                width as usize,
                matches!(enc, Encoding::Two),
                rules,
                aig,
            ),
            OpClass::Logic => {
                logic::blast(&n.op, &args, width, enc, &rules, aig).map_err(|e| e.at_node(i))?
            }
            OpClass::Arith => match fuse_plan.cut.get(&i) {
                Some(low) => cut_product(n, &args, (width as usize, *low), enc, rules, aig)?,
                None => arith::blast_shared(&n.op, &args, width, enc, &rules, &mut dividers, aig)?,
            },
            OpClass::Tristate => {
                let (bits, drive) =
                    blast_tristate(i, n, &args, enc, aig, &sigs.zmap, &sigs.drives, m)?;
                sigs.drives.insert(n.out, drive);
                bits
            }
        };
        if let Some(f) = fills.as_deref_mut() {
            f.own(&n.op, &args, rules, aig, &mut bits)?;
            if let Op::Add | Op::Sub | Op::Neg | Op::Mul | Op::Div { .. } | Op::Mod { .. } = n.op {
                let root = fuse_plan.roots.get(&i).map(|r| r.low);
                let built = root.or(fuse_plan.cut.get(&i).copied());
                f.arith(
                    &args,
                    rules,
                    aig,
                    &mut bits,
                    built.unwrap_or(width as usize),
                );
            }
        }
        if !matches!(n.op, Op::Tristate { .. } | Op::Resolve | Op::Undriven)
            && let Some(d) = drive_through(&n.op, &n.args, &sigs.values, &sigs.drives, width)
        {
            sigs.drives.insert(n.out, d);
        }
        sigs.insert(n.out, bits, taints);
        if let Some(r) = &mut readers {
            let unread = r.is_unread(n.out).then_some(n.out);
            for s in own.into_iter().filter(|s| r.read(*s)).chain(unread) {
                sigs.free(s, &def);
            }
        }
        done += 1;
        for &u in users.get(&i).map(Vec::as_slice).unwrap_or_default() {
            waiting[u] -= 1;
            if waiting[u] == 0 {
                queue.push(Reverse(u));
            }
        }
    }
    if done != m.nodes.len() {
        return Err(Refusal::internal(
            "comb",
            format!("{} nodes are in a combinational loop", m.nodes.len() - done),
        ));
    }
    // A signal inside a sum tree has no bits.
    let has_bits = |s: &&SigId| def.get(s).is_some_and(|i| !fuse_plan.inner.contains(i));
    for s in keep.unwrap_or_default().iter().filter(has_bits) {
        sigs.make(*s, (m, &def), (enc, rules), &mut readers, aig)?;
    }
    Ok((
        Blasted {
            sigs: sigs.values,
            drives: sigs.drives,
        },
        sigs.zmap,
    ))
}

/// A product of which only the `low` low bits are read: the product of the low bits of its operands, with
/// the x of all of their bits (`fuse::Needs`).
fn cut_product(
    n: &crate::ir::Node,
    args: &[&[XLit]],
    (width, low): (usize, usize),
    enc: Encoding,
    rules: Rules,
    aig: &mut AigBuilder,
) -> Result<Vec<XLit>, Refusal> {
    let above = |a: &&[XLit]| a.get(low..).unwrap_or_default().to_vec();
    let mut xs = args.iter().flat_map(above).filter(|b| b.x != Lit::FALSE);
    let mut none = arith::DivCache::default();
    let w = u32::try_from(low).unwrap_or(u32::MAX);
    if enc == Encoding::Two && xs.next().is_some() {
        // Such a bit would be a free value of the result. No operand has one: its x rail is 0.
        let w = u32::try_from(width).unwrap_or(u32::MAX);
        return arith::blast_shared(&n.op, args, w, enc, &rules, &mut none, aig);
    }
    let cut: Vec<&[XLit]> = args.iter().map(|a| a.get(..low).unwrap_or(a)).collect();
    let mut bits = arith::blast_shared(&n.op, &cut, w, enc, &rules, &mut none, aig)?;
    let mut x = bits.first().map_or(Lit::FALSE, |b| b.x);
    for b in args.iter().flat_map(above).filter(|b| b.x != Lit::FALSE) {
        x = if x == Lit::FALSE {
            b.x
        } else {
            !aig.and(!x, !b.x)
        };
    }
    for b in &mut bits {
        b.x = x;
    }
    Ok(fuse::unread(bits, width, x, aig))
}

#[cfg(feature = "mutation-controls")]
fn drops_label_taint(rules: Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::LabelXzTaintDropped)
}

#[cfg(not(feature = "mutation-controls"))]
fn drops_label_taint(_rules: Rules) -> bool {
    false
}

/// The tainted bits of a signal, as wide as the signal (a signal with no entry has none), so
/// that a concatenation keeps the bit positions of its parts.
pub(crate) fn bits_of(m: &Module, map: &BTreeMap<SigId, Vec<bool>>, s: SigId) -> Vec<bool> {
    let w = m.sigs.get(s.index()).map_or(0, |s| s.width as usize);
    let mut b = map.get(&s).cloned().unwrap_or_default();
    b.resize(w, false);
    b
}

/// The name of an op, without its fields.
fn op_name(op: &Op) -> String {
    let text = format!("{op:?}");
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// The operands of an op that real logic reads. The ops that pass bits through unchanged
/// (concatenation, replication, slices, extension, the data of a mux, select or dynamic slice)
/// do not use their data as logic; every other operand does.
pub(crate) fn logic_operands(op: &Op, count: usize) -> Vec<usize> {
    match op {
        Op::Concat | Op::Repl(_) | Op::Slice { .. } | Op::Ext { .. } | Op::Resolve => Vec::new(),
        Op::Mux { .. } | Op::Select { .. } => vec![0],
        Op::DynSlice { .. } => vec![1],
        _ => (0..count).collect(),
    }
}

/// IEEE 1364.1-2002 5.5: a z may not reach real logic, and a label bit that no wildcard covers
/// is not x or z. The labels are checked first, so a select with an x or z label reports the
/// label.
fn check_x_z_use(
    node: usize,
    n: &crate::ir::Node,
    arg_z: &[Vec<bool>],
    arg_u: &[Vec<bool>],
) -> Result<(), Refusal> {
    let z_refusal = |k: usize, bit: usize| Refusal::ZOperand {
        node,
        op: op_name(&n.op),
        operand: k,
        bit: u32::try_from(bit).unwrap_or(u32::MAX),
    };
    if let Op::Select { wild, .. } = &n.op {
        // The labels sit at the odd positions before the default.
        for k in (1..arg_z.len().saturating_sub(1)).step_by(2) {
            let item = k / 2;
            let covered = |bit: usize| wild.get(item).is_some_and(|w| w.get(bit) == Some(&true));
            let width = arg_z[k].len().max(arg_u[k].len());
            for bit in (0..width).filter(|b| !covered(*b)) {
                if arg_u[k].get(bit) == Some(&true) {
                    return Err(Refusal::LabelXz {
                        node,
                        item,
                        bit: u32::try_from(bit).unwrap_or(u32::MAX),
                    });
                }
                if arg_z[k].get(bit) == Some(&true) {
                    return Err(z_refusal(k, bit));
                }
            }
        }
    }
    for k in logic_operands(&n.op, arg_z.len()) {
        if let Some(bit) = arg_z[k].iter().position(|b| *b) {
            return Err(z_refusal(k, bit));
        }
    }
    Ok(())
}

/// Which bits of the result of an op come from a source bit: a constant bit for which `src`
/// holds, or, with `tristate`, a tristate driver. `args` has the same for the operands (bit 0
/// first; a signal with no entry has none). Only the ops that pass bits through unchanged keep
/// it; every other op reads the bit as x.
pub(crate) fn taint(
    op: &Op,
    args: &[Vec<bool>],
    width: u32,
    src: fn(Bit4) -> bool,
    tristate: bool,
) -> Vec<bool> {
    let w = width as usize;
    let at = |v: &Vec<bool>, i: usize| v.get(i).copied().unwrap_or(false);
    match op {
        Op::Const(b) => b.bits().iter().map(|x| src(*x)).collect(),
        Op::Tristate { .. } | Op::Resolve => vec![tristate; w],
        Op::Concat => args.iter().rev().flat_map(|z| z.iter().copied()).collect(),
        Op::Repl(k) => {
            let one = args.first().cloned().unwrap_or_default();
            (0..*k).flat_map(|_| one.clone()).collect()
        }
        Op::Slice { lo, width } => (0..*width as usize)
            .map(|i| at(&args[0], *lo as usize + i))
            .collect(),
        Op::Ext { signed, .. } => {
            let a = args.first().cloned().unwrap_or_default();
            let fill = *signed && a.last().copied().unwrap_or(false);
            (0..w)
                .map(|i| if i < a.len() { a[i] } else { fill })
                .collect()
        }
        Op::DynSlice { .. } => {
            let any = args.first().is_some_and(|a| a.iter().any(|b| *b));
            vec![any; w]
        }
        Op::Mux { .. } => (0..w).map(|i| at(&args[1], i) || at(&args[2], i)).collect(),
        Op::Select { .. } => {
            let values = args.iter().skip(2).step_by(2).chain(args.last());
            let mut out = vec![false; w];
            for v in values {
                for (i, o) in out.iter_mut().enumerate() {
                    *o |= at(v, i);
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// The refusal of a read of a three-state net by an op that selects among data (a conditional, a
/// select, a dynamic slice): the data of those ops is not logic for a z constant, but the drive
/// of a three-state net would be lost, so the read is refused like an operator.
fn check_drive_use(
    node: usize,
    n: &crate::ir::Node,
    from_driver: &[Vec<bool>],
) -> Result<(), Refusal> {
    let data: Vec<usize> = match &n.op {
        Op::Mux { .. } => vec![1, 2],
        Op::Select { .. } => (2..n.args.len().saturating_sub(1))
            .step_by(2)
            .chain(n.args.len().checked_sub(1))
            .collect(),
        Op::DynSlice { .. } => vec![0],
        _ => return Ok(()),
    };
    for k in data {
        if from_driver
            .get(k)
            .is_some_and(|bits| bits.iter().any(|b| *b))
        {
            return Err(Refusal::ZOperand {
                node,
                op: op_name(&n.op),
                operand: k,
                bit: 0,
            });
        }
    }
    Ok(())
}

/// The drive of the result of an op that passes bits through unchanged (concatenation,
/// replication, slice, extension) when some operand has a drive: the drive of each source bit,
/// and driven for a bit that no operand supplies (the fill of a zero extension). `None` when no
/// operand has a drive.
fn drive_through(
    op: &Op,
    args: &[SigId],
    values: &BTreeMap<SigId, Vec<XLit>>,
    drives: &BTreeMap<SigId, Vec<XLit>>,
    width: u32,
) -> Option<Vec<XLit>> {
    if !matches!(
        op,
        Op::Concat | Op::Repl(_) | Op::Slice { .. } | Op::Ext { .. }
    ) || !args.iter().any(|a| drives.contains_key(a))
    {
        return None;
    }
    let on_bit = XLit::defined(Lit::TRUE);
    let of = |a: &SigId| -> Vec<XLit> {
        let len = values.get(a).map_or(0, Vec::len);
        let mut d = drives.get(a).cloned().unwrap_or_default();
        d.resize(len, on_bit);
        d
    };
    let at = |v: &Vec<XLit>, i: usize| v.get(i).copied().unwrap_or(on_bit);
    let w = width as usize;
    Some(match op {
        Op::Concat => args.iter().rev().flat_map(of).collect(),
        Op::Repl(k) => {
            let one = of(args.first()?);
            (0..*k).flat_map(|_| one.clone()).collect()
        }
        Op::Slice { lo, width } => {
            let a = of(args.first()?);
            (0..*width as usize)
                .map(|i| at(&a, *lo as usize + i))
                .collect()
        }
        Op::Ext { signed, .. } => {
            let a = of(args.first()?);
            let fill = if *signed {
                a.last().copied().unwrap_or(on_bit)
            } else {
                on_bit
            };
            (0..w).map(|i| a.get(i).copied().unwrap_or(fill)).collect()
        }
        _ => return None,
    })
}

/// Blasts a three-state driver or a resolution: the value and the drive of the result.
#[allow(
    clippy::too_many_arguments,
    reason = "the state of the pass over the nodes"
)]
fn blast_tristate(
    node: usize,
    n: &crate::ir::Node,
    args: &[&[XLit]],
    enc: Encoding,
    aig: &mut AigBuilder,
    zmap: &BTreeMap<SigId, Vec<bool>>,
    drives: &BTreeMap<SigId, Vec<XLit>>,
    m: &Module,
) -> Result<(Vec<XLit>, Vec<XLit>), Refusal> {
    match &n.op {
        Op::Tristate { en, d } => {
            // The enable and the data are logic: a z in either is refused.
            for (k, s) in [en, d].into_iter().enumerate() {
                if let Some(bit) = bits_of(m, zmap, *s).iter().position(|b| *b) {
                    return Err(Refusal::ZOperand {
                        node,
                        op: op_name(&n.op),
                        operand: k,
                        bit: u32::try_from(bit).unwrap_or(u32::MAX),
                    });
                }
            }
            let (Some(en_bits), Some(d_bits)) = (args.first(), args.get(1)) else {
                return Err(Refusal::internal(
                    "tristate",
                    "a driver has no enable or data",
                ));
            };
            let Some(en_bit) = en_bits.first() else {
                return Err(Refusal::internal(
                    "tristate",
                    "a driver has an empty enable",
                ));
            };
            Ok(tristate::driver(*en_bit, d_bits, enc, aig))
        }
        Op::Undriven => {
            // Value x, drive known 0: a driver that is never on, with an x value.
            let off = XLit::defined(Lit::FALSE);
            let x = vec![
                XLit {
                    v: Lit::FALSE,
                    x: Lit::TRUE
                };
                width_of(m, n)
            ];
            Ok(tristate::driver(off, &x, enc, aig))
        }
        Op::Resolve => {
            let mut ds: Vec<&[XLit]> = Vec::with_capacity(n.args.len());
            for (k, a) in n.args.iter().enumerate() {
                match drives.get(a) {
                    Some(d) => ds.push(d.as_slice()),
                    None => return Err(Refusal::PlainDriver { node, operand: k }),
                }
            }
            Ok(tristate::resolve(args, &ds, enc, aig))
        }
        other => Err(Refusal::internal(
            "tristate",
            format!("the tristate blaster does not handle {other:?}"),
        )),
    }
}

fn width_of(m: &Module, n: &crate::ir::Node) -> usize {
    m.sigs.get(n.out.index()).map_or(0, |s| s.width as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Node, Sig};

    /// The taints of a slice are those that the rule for all nodes gives from a copy of the operand.
    #[test]
    fn the_taints_of_a_slice_are_those_of_the_rule() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) % n
        };
        let mut set = 0;
        for round in 0..2000 {
            let from = 1 + below(12);
            let lo = below(from);
            let width = u32::try_from(1 + below(from - lo)).expect("small");
            let sig = |width: u64| Sig {
                width: u32::try_from(width).expect("small"),
                name: None,
            };
            let m = Module {
                name: "m".to_owned(),
                ports: Vec::new(),
                sigs: vec![sig(from), sig(u64::from(width))],
                nodes: Vec::new(),
                regs: Vec::new(),
                latches: Vec::new(),
                clock_gates: Vec::new(),
                insts: Vec::new(),
            };
            let n = Node {
                op: Op::Slice {
                    lo: u32::try_from(lo).expect("small"),
                    width,
                },
                args: vec![SigId(0)],
                out: SigId(1),
            };
            // No entry, one of the whole signal and a shorter one, as `bits_of` reads them.
            let mut map = || -> BTreeMap<SigId, Vec<bool>> {
                let len = match below(3) {
                    0 => return BTreeMap::new(),
                    1 => from,
                    _ => below(from + 1),
                };
                BTreeMap::from([(SigId(0), (0..len).map(|_| below(2) == 0).collect())])
            };
            let sigs = Signals {
                zmap: map(),
                umap: map(),
                tmap: map(),
                ..Signals::default()
            };
            let of = |map| vec![bits_of(&m, map, SigId(0))];
            let args = [of(&sigs.zmap), of(&sigs.umap), of(&sigs.tmap)];
            assert_eq!(check_x_z_use(0, &n, &args[0], &args[1]), Ok(()));
            assert_eq!(check_drive_use(0, &n, &args[2]), Ok(()));
            let rules = Rules::exact();
            let want = Taints::new(&n, [&args[0], &args[1], &args[2]], width, rules);
            let got = sigs.taints_of_slice(&n, rules).expect("a slice");
            assert_eq!(got.z, want.z, "{round}");
            assert_eq!(got.unknown, want.unknown, "{round}");
            assert_eq!(got.driver, want.driver, "{round}");
            set += got.z.iter().filter(|b| **b).count();
        }
        assert!(set > 500, "{set}");
    }
}
