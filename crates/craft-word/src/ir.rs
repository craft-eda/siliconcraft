//! The Word IR model: modules of ops over values, stored in columns.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::id::DpRegionId;
use craft_core::work::Probe;
use craft_db::Column;

use crate::bits::Bits;
use crate::codes::{
    WRD0001, WRD0002, WRD0003, WRD0004, WRD0101, WRD0102, WRD0103, WRD0104, WRD0106, WRD0109,
    WRD0118, WRD0119, WRD0122, WRD0142, WRD0143, WRD0150, WRD0151,
};
use crate::ids::{MAX_WIDTH, NONE, OpId, StrId, ValueId, WModuleId};
use crate::op::{OpKind, OpSpec, Pred, ResetKind, SrcSpan};
use crate::rank::IdSet;
use crate::ty::Ty;
use crate::undef::Anchor;

/// Whether a value is the one a design is edited in, or a frozen copy of it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// The design under optimisation.
    Working,
    /// A frozen copy, kept to check later results against. Datapath region tags do not
    /// change in it.
    Golden,
}

/// Register flag: the register has an enable.
pub(crate) const REG_ENABLE: u32 = 1;
/// Register flag: the register has a reset.
pub(crate) const REG_RESET: u32 = 2;
/// Register flag: the reset is asynchronous. Needs [`REG_RESET`].
pub(crate) const REG_ASYNC: u32 = 4;
/// Register flag: the synchronous reset acts only while the enable is 1. Needs
/// [`REG_ENABLE`] and [`REG_RESET`], and not [`REG_ASYNC`].
pub(crate) const REG_EN_FIRST: u32 = 8;
/// Register and latch flag: the declaration carries `(* keep *)`, so no pass removes the
/// element, however little reads it, and what it needs stays.
pub(crate) const REG_KEEP: u32 = 16;
/// Port flag, in the second word of the attribute of an `input` or `output` op: the port is
/// declared as a vector of one bit (`logic [0:0] q`), not as a scalar, so its bit keeps the
/// name `q[0]`. The other bits of the word are the port index.
pub(crate) const PORT_VECTOR: u32 = 1 << 31;
/// Every register flag.
const REG_FLAGS: u32 = REG_ENABLE | REG_RESET | REG_ASYNC | REG_EN_FIRST | REG_KEEP;

/// The shape of a `reg` op. The operands are the clock, the data, then the enable if `enable`,
/// then the reset signal and the reset value if `reset` is set.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RegShape {
    /// Whether the register has an enable.
    pub enable: bool,
    /// The reset of the register, if it has one.
    pub reset: Option<ResetKind>,
}

/// The Word IR of a design.
///
/// IDs are row indexes: modules, ops and values are numbered in creation order, and a killed
/// object keeps its row. Every table is a copy-on-write [`Column`], so an edit that touches
/// few rows shares the other chunks with the old value.
#[derive(Clone, Debug)]
pub struct WordIr {
    pub(crate) role: Role,
    /// The operand pool: `ValueId`s, `ops_args` gives each op a range of it.
    pub(crate) args_value: Column<u32>,
    /// The constant pool: little-endian words, `ops_attr` gives each constant a range.
    pub(crate) consts_words: Column<u32>,
    pub(crate) modules_alive: Column<bool>,
    pub(crate) modules_library: Column<bool>,
    pub(crate) modules_name: Column<u32>,
    pub(crate) ops_alive: Counted<bool>,
    pub(crate) ops_args: Column<[u32; 2]>,
    pub(crate) ops_attr: Column<[u32; 2]>,
    pub(crate) ops_kind: Column<OpKind>,
    pub(crate) ops_module: Counted<u32>,
    pub(crate) ops_dp_region: Column<Option<DpRegionId>>,
    /// Per op: the stored words of its anchor (`crate::undef`), `[u32::MAX, 0]` for none.
    pub(crate) ops_anchor: Column<[u32; 2]>,
    pub(crate) ops_results: Column<[u32; 2]>,
    pub(crate) ops_span: Column<[u32; 2]>,
    pub(crate) ops_span_file: Column<u32>,
    pub(crate) strings: Column<Arc<str>>,
    pub(crate) values_op: Column<u32>,
    pub(crate) values_width: Column<u32>,
    /// Per value: the element width of an array value, 0 for an integer. The width above is
    /// then the number of elements times this.
    pub(crate) values_elem: Column<u32>,
    /// Derived from `strings`: the first row of each string.
    pub(crate) intern: Arc<BTreeMap<Arc<str>, u32>>,
    /// Derived: the port ops (inputs and outputs) of each module in creation order.
    pub(crate) ports: Arc<Vec<Vec<u32>>>,
    /// Derived: every op (live or killed) of each module in creation order, so a pass over
    /// one module costs its size and not the size of the design. Each module's list is shared
    /// on its own, so an edit after a clone copies the list of its module only.
    pub(crate) mod_ops: Arc<Vec<Arc<Vec<u32>>>>,
    /// The `inout` ports and the attach lists, beside the graph (`attach.rs`).
    pub(crate) wires: crate::attach::Wires,
    /// The work counters of the cost tests; off by default.
    pub(crate) probes: Probes,
}

impl Default for WordIr {
    fn default() -> Self {
        WordIr::new()
    }
}

/// The attribute of an op as built, before names are interned.
enum Attr<'a> {
    Plain([u32; 2]),
    Port(&'a str, OpKind),
    Const(&'a Bits),
    Inst(WModuleId, &'a str),
    /// The flags (registers only) and the name of a register, latch or clock gate.
    Seq(u32, &'a str),
    /// The words of the terms of a `macc` (`crate::macc`), stored in the constant pool.
    Macc(Vec<u32>),
}

/// An op that passed the local rules.
struct Shape<'a> {
    kind: OpKind,
    args: Vec<ValueId>,
    attr: Attr<'a>,
    results: Vec<Ty>,
}

impl<'a> Shape<'a> {
    fn with_attr(mut self, attr: Attr<'a>) -> Self {
        self.attr = attr;
        self
    }

    fn plain(kind: OpKind, args: Vec<ValueId>, attr: [u32; 2], result: u32) -> Self {
        Shape::typed(kind, args, attr, Ty::Int(result))
    }

    fn typed(kind: OpKind, args: Vec<ValueId>, attr: [u32; 2], result: Ty) -> Self {
        Shape {
            kind,
            args,
            attr: Attr::Plain(attr),
            results: vec![result],
        }
    }
}

/// The kinds that [`WordIr::rewrite_op`] turns into a `macc`: the roots of an addend tree.
fn rewritable(kind: OpKind) -> bool {
    matches!(
        kind,
        OpKind::Add
            | OpKind::Sub
            | OpKind::Mul
            | OpKind::Neg
            | OpKind::Shl
            | OpKind::Zext
            | OpKind::Sext
            | OpKind::Macc
    )
}

/// What the two attribute words of an op hold: which of them is a row of another table. A copy
/// or a comparison of ops of two values goes by it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum AttrForm {
    /// Numbers, or nothing: they mean the same in every value.
    Numbers,
    /// The name of a port, a string; then its index and the vector mark.
    Port,
    /// The flags; then the name, a string.
    Named,
    /// The callee, a module; then the name, a string.
    Inst,
    /// A range of the constant pool.
    Pool,
}

/// The form of the attribute of a kind. A new kind is placed here, so there is no other arm.
pub(crate) fn attr_form(kind: OpKind) -> AttrForm {
    match kind {
        OpKind::Input | OpKind::Output => AttrForm::Port,
        OpKind::Const | OpKind::Macc => AttrForm::Pool,
        OpKind::Inst => AttrForm::Inst,
        OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Memory => AttrForm::Named,
        OpKind::Undef
        | OpKind::Freeze
        | OpKind::Add
        | OpKind::Sub
        | OpKind::Mul
        | OpKind::DivU
        | OpKind::DivS
        | OpKind::ModU
        | OpKind::ModS
        | OpKind::Neg
        | OpKind::And
        | OpKind::Or
        | OpKind::Xor
        | OpKind::Not
        | OpKind::AndR
        | OpKind::OrR
        | OpKind::XorR
        | OpKind::Icmp
        | OpKind::Shl
        | OpKind::ShrU
        | OpKind::ShrS
        | OpKind::Extract
        | OpKind::Concat
        | OpKind::Replicate
        | OpKind::Zext
        | OpKind::Sext
        | OpKind::Shiftx
        | OpKind::Mux
        | OpKind::OnehotMux
        | OpKind::Tristate
        | OpKind::ArrayCreate
        | OpKind::ArrayGet
        | OpKind::ArrayInject
        | OpKind::Bitcast
        | OpKind::ReadPort
        | OpKind::WritePort => AttrForm::Numbers,
    }
}

/// The kinds whose operands may be arrays. Every other kind reads integers only.
pub(crate) fn takes_arrays(kind: OpKind) -> bool {
    matches!(
        kind,
        OpKind::ArrayGet
            | OpKind::ArrayInject
            | OpKind::Bitcast
            | OpKind::Freeze
            | OpKind::Mux
            | OpKind::Reg
            | OpKind::ReadPort
            | OpKind::WritePort
    )
}

/// Whether an op of this kind may read the value of a `memory`: a port op, as its first
/// operand. No other op reads a memory.
pub(crate) fn takes_memory(kind: OpKind) -> bool {
    matches!(kind, OpKind::ReadPort | OpKind::WritePort)
}

/// The counters that the cost tests of the passes read: the work of a pass in op rows read and in
/// lookups that a table did not answer, which does not depend on the load of the machine. They
/// are off unless a test turns them on ([`WordIr::set_probes`]) and count from any thread into
/// the same counters; clones of the IR count into them too.
#[derive(Clone, Debug, Default)]
pub struct Probes {
    /// The op rows that the edits and queries of one module visited.
    pub rows: Probe,
    /// The lookups answered by binary search or by hashing and not by a dense table.
    pub sparse: Probe,
    /// The worklist pops of the fold after resolve (counted by the lowering of the frontend).
    pub fold_pops: Probe,
    /// The steps of the signal walk of the bit split (counted by the lowering of the frontend).
    pub root_steps: Probe,
    /// The bits folded by `fold_bits` (counted by the lowering of the frontend).
    pub fold_bits: Probe,
}

impl Probes {
    /// Counters that count, from zero.
    #[must_use]
    pub fn counting() -> Probes {
        Probes {
            rows: Probe::counting(),
            sparse: Probe::counting(),
            fold_pops: Probe::counting(),
            root_steps: Probe::counting(),
            fold_bits: Probe::counting(),
        }
    }
}

/// A column whose `get` reads count into a probe, so a loop over the rows of the whole design
/// through `get` shows in [`Probes::rows`]; `iter` and `chunk` are not counted. It is a plain
/// column while the probe is off.
#[derive(Clone, Debug)]
pub(crate) struct Counted<T: Clone> {
    col: Column<T>,
    probe: Probe,
}

impl<T: Clone> Counted<T> {
    pub(crate) fn new() -> Self {
        Counted {
            col: Column::new(),
            probe: Probe::off(),
        }
    }

    pub(crate) fn from_column(c: Column<T>) -> Self {
        Counted {
            col: c,
            probe: Probe::off(),
        }
    }

    /// The row `row`; a read counts as one visited row.
    pub(crate) fn get(&self, row: u32) -> &T {
        self.probe.add(1);
        self.col.get(row)
    }
}

impl<T: Clone> std::ops::Deref for Counted<T> {
    type Target = Column<T>;

    fn deref(&self) -> &Column<T> {
        &self.col
    }
}

impl<T: Clone> std::ops::DerefMut for Counted<T> {
    fn deref_mut(&mut self) -> &mut Column<T> {
        &mut self.col
    }
}

fn err(code: craft_api::diag::Code, msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, msg)
}

/// Checks the flags of a register op.
///
/// # Errors
/// `WRD0109` for a bit above bit 4, or bit 2 (asynchronous reset) without bit 1 (reset);
/// `WRD0122` for bit 3 (reset under the enable) without bits 0 and 1 or with bit 2.
pub(crate) fn check_reg_flags(flags: u32) -> Result<(), Diagnostic> {
    if flags & !REG_FLAGS != 0 {
        return Err(err(
            WRD0109,
            format!("register flags {flags:#b} set a bit above bit 4"),
        ));
    }
    if flags & REG_ASYNC != 0 && flags & REG_RESET == 0 {
        return Err(err(
            WRD0109,
            format!("register flags {flags:#b} name an asynchronous reset without a reset"),
        ));
    }
    if flags & REG_EN_FIRST != 0
        && (flags & (REG_ENABLE | REG_RESET) != REG_ENABLE | REG_RESET || flags & REG_ASYNC != 0)
    {
        return Err(err(
            WRD0122,
            format!(
                "register flags {flags:#b} name a synchronous reset under the enable without an enable, a synchronous reset, or with an asynchronous reset"
            ),
        ));
    }
    Ok(())
}

/// A result width: 1 to `MAX_WIDTH`.
fn result_width(rule: &str, w: u64) -> Result<u32, Diagnostic> {
    match u32::try_from(w) {
        Ok(w) if (1..=MAX_WIDTH).contains(&w) => Ok(w),
        _ => Err(err(
            WRD0101,
            format!("{rule}: width {w} is not between 1 and {MAX_WIDTH}"),
        )),
    }
}

impl WordIr {
    /// An empty working value.
    #[must_use]
    pub fn new() -> WordIr {
        WordIr {
            role: Role::Working,
            args_value: Column::new(),
            consts_words: Column::new(),
            modules_alive: Column::new(),
            modules_library: Column::new(),
            modules_name: Column::new(),
            ops_alive: Counted::new(),
            ops_args: Column::new(),
            ops_attr: Column::new(),
            ops_kind: Column::new(),
            ops_module: Counted::new(),
            ops_dp_region: Column::new(),
            ops_anchor: Column::new(),
            ops_results: Column::new(),
            ops_span: Column::new(),
            ops_span_file: Column::new(),
            strings: Column::new(),
            values_op: Column::new(),
            values_width: Column::new(),
            values_elem: Column::new(),
            intern: Arc::new(BTreeMap::new()),
            ports: Arc::new(Vec::new()),
            mod_ops: Arc::new(Vec::new()),
            wires: crate::attach::Wires::new(),
            probes: Probes::default(),
        }
    }

    /// Turns the work counters on (or off, with `Probes::default()`): a test reads them after a
    /// pass, which may run on other threads. Clones of this value count into the same counters.
    pub fn set_probes(&mut self, probes: Probes) {
        self.ops_alive.probe = probes.rows.clone();
        self.ops_module.probe = probes.rows.clone();
        self.probes = probes;
    }

    /// The work counters of this value.
    #[must_use]
    pub fn probes(&self) -> &Probes {
        &self.probes
    }

    /// A copy with the role `Golden`.
    #[must_use]
    pub fn golden(&self) -> WordIr {
        let mut g = self.clone();
        g.role = Role::Golden;
        g
    }

    /// An editable copy of a frozen value (role `Working`). The golden side of `synth.check`
    /// lowers the mechanical forms of the array, memory and computed-extract ops on it; the
    /// frozen value itself stays as it is.
    #[must_use]
    pub fn thawed(&self) -> WordIr {
        let mut w = self.clone();
        w.role = Role::Working;
        w
    }

    /// Whether this is the working value or a frozen copy.
    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }

    pub(crate) fn intern(&mut self, s: &str) -> u32 {
        if let Some(i) = self.intern.get(s) {
            return *i;
        }
        let a: Arc<str> = Arc::from(s);
        let i = self.strings.push(Arc::clone(&a));
        Arc::make_mut(&mut self.intern).insert(a, i);
        i
    }

    // ----- modules -----

    /// Adds a module.
    ///
    /// # Errors
    /// `WRD0003` on a golden value.
    pub fn add_module(&mut self, name: &str) -> Result<WModuleId, Diagnostic> {
        self.check_editable()?;
        Ok(self.push_module(name, false))
    }

    /// Adds the row of a module, a library module or not.
    pub(crate) fn push_module(&mut self, name: &str, library: bool) -> WModuleId {
        let n = self.intern(name);
        let id = self.modules_name.push(n);
        self.modules_alive.push(true);
        self.modules_library.push(library);
        Arc::make_mut(&mut self.ports).push(Vec::new());
        Arc::make_mut(&mut self.mod_ops).push(Arc::new(Vec::new()));
        Arc::make_mut(&mut self.wires.by_module).push(crate::attach::ModWires::default());
        WModuleId::new(id)
    }

    /// Adds a library module: the ports of a cell of a library and no body. Its name is the
    /// name of the cell. It takes `word.input` ops and `word.output` ops that have a width
    /// and no driver ([`OpSpec::LibraryOutput`]), and no other op. An `inst` may call it, and
    /// the paths through the cell are the operands of its outputs.
    ///
    /// # Errors
    /// `WRD0003` on a golden value.
    pub fn add_library_module(&mut self, name: &str) -> Result<WModuleId, Diagnostic> {
        self.check_editable()?;
        Ok(self.push_module(name, true))
    }

    /// Whether `m` is a library module.
    ///
    /// # Panics
    /// Panics when `m` is not a module of this value.
    #[must_use]
    pub fn is_library(&self, m: WModuleId) -> bool {
        *self.modules_library.get(m.raw())
    }

    pub(crate) fn check_editable(&self) -> Result<(), Diagnostic> {
        if self.role == Role::Golden {
            Err(err(WRD0003, "the golden copy cannot be edited"))
        } else {
            Ok(())
        }
    }

    /// The live modules in ID order.
    #[must_use]
    pub fn modules(&self) -> Vec<WModuleId> {
        (0..self.modules_alive.len())
            .filter(|i| *self.modules_alive.get(*i))
            .map(WModuleId::new)
            .collect()
    }

    /// The name of a module.
    ///
    /// # Panics
    /// Panics when `m` is not a module of this value.
    #[must_use]
    pub fn module_name(&self, m: WModuleId) -> &str {
        self.str(StrId::new(*self.modules_name.get(m.raw())))
    }

    pub(crate) fn check_module(&self, m: WModuleId) -> Result<(), Diagnostic> {
        if m.raw() < self.modules_alive.len() && *self.modules_alive.get(m.raw()) {
            Ok(())
        } else {
            Err(err(WRD0103, format!("{m} does not exist")))
        }
    }

    // ----- queries -----

    /// The text of an interned string.
    ///
    /// # Panics
    /// Panics when `s` is not a string of this value.
    #[must_use]
    pub fn str(&self, s: StrId) -> &str {
        self.strings.get(s.raw())
    }

    /// The number of ops, live and killed.
    #[must_use]
    pub fn op_count(&self) -> u32 {
        self.ops_alive.len()
    }

    /// The number of values, live and killed.
    #[must_use]
    pub fn value_count(&self) -> u32 {
        self.values_op.len()
    }

    /// The kind of an op.
    ///
    /// # Panics
    /// Panics when `op` is not an op of this value (also for the other queries of an op).
    #[must_use]
    pub fn op_kind(&self, op: OpId) -> OpKind {
        *self.ops_kind.get(op.raw())
    }

    /// The module of an op.
    #[must_use]
    pub fn op_module(&self, op: OpId) -> WModuleId {
        WModuleId::new(*self.ops_module.get(op.raw()))
    }

    /// The operands of an op, in order.
    #[must_use]
    pub fn op_args(&self, op: OpId) -> Vec<ValueId> {
        let [start, count] = *self.ops_args.get(op.raw());
        (start..start + count)
            .map(|i| ValueId::new(*self.args_value.get(i)))
            .collect()
    }

    /// The IDs of the values the op makes, as raw `ValueId`s.
    #[must_use]
    pub fn op_results(&self, op: OpId) -> Range<u32> {
        let [first, count] = *self.ops_results.get(op.raw());
        first..first + count
    }

    /// The attribute of an op: two words whose meaning depends on the kind.
    #[must_use]
    pub fn op_attr(&self, op: OpId) -> [u32; 2] {
        *self.ops_attr.get(op.raw())
    }

    /// Whether the port `op` is declared as a vector of one bit (see [`WordIr::set_port_vector`]).
    #[must_use]
    pub fn port_is_vector(&self, op: OpId) -> bool {
        matches!(self.op_kind(op), OpKind::Input | OpKind::Output)
            && self.op_attr(op)[1] & PORT_VECTOR != 0
    }

    /// Marks the one-bit port `op` as declared with a range, as `logic [0:0] q`: a netlist
    /// writes its bit as `q[0]` and not as the scalar `q`. A port of more bits is a vector
    /// already and needs no mark.
    ///
    /// # Errors
    /// `WRD0103` when `op` is missing, dead or not an `input` or `output`; `WRD0109` when the
    /// port is not one bit wide. A failing call changes nothing.
    pub fn set_port_vector(&mut self, op: OpId) -> Result<(), Diagnostic> {
        self.check_editable()?;
        if op.raw() >= self.ops_alive.len()
            || !self.is_alive(op)
            || !matches!(self.op_kind(op), OpKind::Input | OpKind::Output)
        {
            return Err(err(
                WRD0103,
                format!("{op} does not exist, was killed or is not a word.input or word.output"),
            ));
        }
        let width = if self.op_kind(op) == OpKind::Input {
            self.value_width(ValueId::new(self.op_results(op).start))
        } else {
            self.port_width(op)
        };
        if width != 1 {
            return Err(err(
                WRD0109,
                format!("{op} is {width} bits wide: only a one-bit port takes the vector mark"),
            ));
        }
        let [name, index] = self.op_attr(op);
        self.ops_attr.set(op.raw(), [name, index | PORT_VECTOR]);
        Ok(())
    }

    /// Marks a `onehot_mux` as the read of an array: the frontend makes it from the decoded
    /// read of an unpacked array with a computed index, and the stage `lower` may open an array
    /// region for it. The value of the op does not change.
    ///
    /// # Errors
    /// `WRD0103` when `op` is missing, dead or not a `word.onehot_mux`. A failing call changes
    /// nothing.
    pub fn set_array_read(&mut self, op: OpId) -> Result<(), Diagnostic> {
        self.check_editable()?;
        if op.raw() >= self.ops_alive.len()
            || !self.is_alive(op)
            || self.op_kind(op) != OpKind::OnehotMux
        {
            return Err(err(
                WRD0103,
                format!("{op} does not exist, was killed or is not a word.onehot_mux"),
            ));
        }
        self.ops_attr.set(op.raw(), [1, 0]);
        Ok(())
    }

    /// Whether `op` is a `onehot_mux` marked as the read of an array.
    #[must_use]
    pub fn is_array_read(&self, op: OpId) -> bool {
        self.op_kind(op) == OpKind::OnehotMux && self.op_attr(op)[0] == 1
    }

    /// The shape of a `reg` op: whether it has an enable and which reset it has. `None` when
    /// `op` is not a `reg` or its flags are not a combination that the verifier accepts.
    #[must_use]
    pub fn reg_shape(&self, op: OpId) -> Option<RegShape> {
        if self.op_kind(op) != OpKind::Reg {
            return None;
        }
        let flags = self.op_attr(op)[0];
        if check_reg_flags(flags).is_err() {
            return None;
        }
        let reset = match (flags & REG_RESET != 0, flags & REG_ASYNC != 0) {
            (false, _) => None,
            (true, false) if flags & REG_EN_FIRST != 0 => Some(ResetKind::SyncEn),
            (true, false) => Some(ResetKind::Sync),
            (true, true) => Some(ResetKind::Async),
        };
        Some(RegShape {
            enable: flags & REG_ENABLE != 0,
            reset,
        })
    }

    /// Whether a `reg`, `latch` or `memory` carries the keep flag (`(* keep *)` in the RTL).
    #[must_use]
    pub fn op_keep(&self, op: OpId) -> bool {
        matches!(
            self.op_kind(op),
            OpKind::Reg | OpKind::Latch | OpKind::Memory
        ) && self.op_attr(op)[0] & REG_KEEP != 0
    }

    /// Sets or clears the keep flag of a `reg`, `latch` or `memory`.
    ///
    /// # Errors
    /// `WRD0003` on a frozen copy, `WRD0103` when `op` is missing, dead, or none of those.
    pub fn set_op_keep(&mut self, op: OpId, keep: bool) -> Result<(), Diagnostic> {
        self.check_editable()?;
        if op.raw() >= self.ops_alive.len()
            || !self.is_alive(op)
            || !matches!(
                self.op_kind(op),
                OpKind::Reg | OpKind::Latch | OpKind::Memory
            )
        {
            return Err(err(
                WRD0103,
                format!(
                    "{op} does not exist, was killed or is not a word.reg, word.latch or word.memory"
                ),
            ));
        }
        let [flags, name] = *self.ops_attr.get(op.raw());
        let flags = if keep {
            flags | REG_KEEP
        } else {
            flags & !REG_KEEP
        };
        self.ops_attr.set(op.raw(), [flags, name]);
        Ok(())
    }

    /// The priority of a `write_port` among the ports of its memory, `None` for any other op.
    #[must_use]
    pub fn write_priority(&self, op: OpId) -> Option<u32> {
        (self.op_kind(op) == OpKind::WritePort).then(|| self.op_attr(op)[0])
    }

    /// The rows and the row width of a `memory` op, `None` for any other op.
    #[must_use]
    pub fn memory_shape(&self, op: OpId) -> Option<(u32, u32)> {
        if self.op_kind(op) != OpKind::Memory {
            return None;
        }
        match self.value_ty(ValueId::new(self.op_results(op).start)) {
            Ty::Array { len, elem } => Some((len, elem)),
            Ty::Int(_) => None,
        }
    }

    /// The memories of module `m` with their `write_port` ops in priority order (the lowest
    /// priority first, the later port wins; equal priorities, which the verifier refuses, stay in
    /// op order), in one pass over the ops of the module and a sort of each list. A memory with
    /// no port has an empty list.
    #[must_use]
    pub fn memory_ports(&self, m: WModuleId) -> Vec<(OpId, Vec<OpId>)> {
        let mut mems: Vec<(OpId, Vec<OpId>)> = Vec::new();
        let mut at: BTreeMap<ValueId, usize> = BTreeMap::new();
        let ops = self.ops_of(m);
        for op in &ops {
            if self.op_kind(*op) == OpKind::Memory {
                at.insert(ValueId::new(self.op_results(*op).start), mems.len());
                mems.push((*op, Vec::new()));
            }
        }
        for op in &ops {
            if self.op_kind(*op) == OpKind::WritePort
                && let Some(i) = self.op_args(*op).first().and_then(|v| at.get(v))
            {
                mems[*i].1.push(*op);
            }
        }
        for (_, ports) in &mut mems {
            ports.sort_by_key(|p| (self.op_attr(*p)[0], p.raw()));
        }
        mems
    }

    /// The predicate of an `icmp` op. `None` when `op` is not an `icmp` or its code is unknown.
    #[must_use]
    pub fn icmp_pred(&self, op: OpId) -> Option<Pred> {
        (self.op_kind(op) == OpKind::Icmp)
            .then(|| Pred::from_code(self.op_attr(op)[0]))
            .flatten()
    }

    /// The anchor of an op, if it has one.
    #[must_use]
    pub fn op_anchor(&self, op: OpId) -> Option<Anchor> {
        Anchor::from_words(*self.ops_anchor.get(op.raw()))
    }

    /// Sets or clears the anchor of an op. A pass that rebuilds an op gives the new op the
    /// anchor of the old one, as it gives it the region tag.
    ///
    /// # Errors
    /// `WRD0003` on a golden value, `WRD0103` when the op does not exist or was killed.
    pub fn set_op_anchor(&mut self, op: OpId, anchor: Option<Anchor>) -> Result<(), Diagnostic> {
        self.check_editable()?;
        if op.raw() >= self.ops_alive.len() || !self.is_alive(op) {
            return Err(err(WRD0103, format!("{op} does not exist or was killed")));
        }
        self.ops_anchor.set(
            op.raw(),
            anchor.map_or(crate::undef::NONE_WORDS, Anchor::words),
        );
        Ok(())
    }

    /// The datapath region tag of an op.
    #[must_use]
    pub fn op_dp_region(&self, op: OpId) -> Option<DpRegionId> {
        *self.ops_dp_region.get(op.raw())
    }

    /// The source location of an op, if it has one.
    #[must_use]
    pub fn op_span(&self, op: OpId) -> Option<SrcSpan<'_>> {
        let file = *self.ops_span_file.get(op.raw());
        if file == NONE {
            return None;
        }
        let [start, end] = *self.ops_span.get(op.raw());
        Some(SrcSpan {
            file: self.str(StrId::new(file)),
            start,
            end,
        })
    }

    /// Whether the op was not killed.
    #[must_use]
    pub fn is_alive(&self, op: OpId) -> bool {
        *self.ops_alive.get(op.raw())
    }

    /// The width of a value in bits.
    #[must_use]
    pub fn value_width(&self, v: ValueId) -> u32 {
        *self.values_width.get(v.raw())
    }

    /// The type of a value.
    ///
    /// # Panics
    /// Panics when `v` is not a value of this IR.
    #[must_use]
    pub fn value_ty(&self, v: ValueId) -> Ty {
        let (w, e) = (
            *self.values_width.get(v.raw()),
            *self.values_elem.get(v.raw()),
        );
        Ty::from_stored(w, e).unwrap_or(Ty::Int(w))
    }

    /// The op that makes a value.
    #[must_use]
    pub fn value_op(&self, v: ValueId) -> OpId {
        OpId::new(*self.values_op.get(v.raw()))
    }

    /// The value of a `word.const` op.
    ///
    /// # Panics
    /// Panics when `op` is not a constant op of this value.
    #[must_use]
    pub fn const_bits(&self, op: OpId) -> Bits {
        let [start, count] = self.op_attr(op);
        let words = (start..start + count)
            .map(|i| *self.consts_words.get(i))
            .collect();
        let width = self.value_width(ValueId::new(self.op_results(op).start));
        Bits::from_raw(width, words)
    }

    /// The live ops of a module in ID order.
    #[must_use]
    pub fn ops_of(&self, m: WModuleId) -> Vec<OpId> {
        self.mod_ops
            .get(m.index())
            .map_or(&[][..], |l| l.as_slice())
            .iter()
            .copied()
            .filter(|i| *self.ops_alive.get(*i))
            .map(OpId::new)
            .collect()
    }

    /// The width of a value that exists and whose op is alive.
    fn live_value(&self, v: ValueId) -> Result<u32, Diagnostic> {
        if v.raw() >= self.values_op.len() {
            return Err(err(WRD0103, format!("{v} does not exist")));
        }
        let op = *self.values_op.get(v.raw());
        if !*self.ops_alive.get(op) {
            return Err(err(
                WRD0103,
                format!("{v} belongs to the killed op wop#{op}"),
            ));
        }
        Ok(*self.values_width.get(v.raw()))
    }

    /// Like `live_value`, and the value must belong to module `m`.
    fn live_in(&self, m: WModuleId, v: ValueId) -> Result<u32, Diagnostic> {
        let w = self.live_value(v)?;
        let vm = self.op_module(self.value_op(v));
        if vm == m {
            Ok(w)
        } else {
            Err(err(WRD0103, format!("{v} belongs to {vm}, not to {m}")))
        }
    }

    /// The type of `mem`, which must be the value of a `memory`.
    fn memory_ty(&self, mem: ValueId) -> Result<Ty, Diagnostic> {
        if self.op_kind(self.value_op(mem)) == OpKind::Memory {
            Ok(self.value_ty(mem))
        } else {
            Err(err(
                WRD0151,
                format!("{mem} is not the value of a word.memory"),
            ))
        }
    }

    fn is_const_value(&self, v: ValueId) -> bool {
        self.op_kind(self.value_op(v)) == OpKind::Const
    }

    /// Whether operand `i` of `op` is the reset value of an asynchronous register.
    fn is_async_reset_value(&self, op: OpId, i: u32) -> bool {
        let [_, count] = *self.ops_args.get(op.raw());
        self.op_kind(op) == OpKind::Reg && self.op_attr(op)[0] & REG_ASYNC != 0 && i + 1 == count
    }

    // ----- building -----

    /// Adds an op to a module after checking the local rules of its kind.
    ///
    /// The result values get the next `ValueId`s in order. An input or output gets the next
    /// port index of its direction in its module: input `i` is operand `i` of an instance and
    /// output `j` is result `j`. The region tag is stored as given.
    ///
    /// # Errors
    /// `WRD0003` on a golden value, `WRD0103` for a missing or dead module, callee or operand
    /// (or an operand of another module), `WRD0002` when the kind does
    /// not fit the form of the spec, `WRD0102` for the wrong operand count, `WRD0101` for a
    /// width rule, `WRD0109` for an attribute, `WRD0106` when an instance does not match its
    /// callee. A failing call changes nothing.
    pub fn add_op(
        &mut self,
        m: WModuleId,
        spec: OpSpec<'_>,
        dp_region: Option<DpRegionId>,
        span: Option<SrcSpan<'_>>,
    ) -> Result<OpId, Diagnostic> {
        self.check_editable()?;
        self.check_module(m)?;
        self.check_library_form(m, &spec)?;
        let shape = self.plan(m, &spec)?;
        if !takes_arrays(shape.kind)
            && let Some(a) = shape.args.iter().find(|a| self.value_ty(**a).is_array())
        {
            return Err(err(
                WRD0142,
                format!(
                    "{}: operand {a} is an array, and this op reads integers only",
                    shape.kind.name()
                ),
            ));
        }
        if let Some(a) = shape.args.iter().enumerate().find_map(|(i, a)| {
            let is_mem = self.op_kind(self.value_op(*a)) == OpKind::Memory;
            (is_mem && !(takes_memory(shape.kind) && i == 0)).then_some(a)
        }) {
            return Err(err(
                WRD0150,
                format!(
                    "{}: operand {a} is the value of a memory, which only a port op reads, as its first operand",
                    shape.kind.name()
                ),
            ));
        }
        let attr = self.store_attr(m, shape.attr);
        Ok(self.add_op_unchecked(
            m,
            shape.kind,
            &shape.args,
            attr,
            &shape.results,
            dp_region,
            span,
        ))
    }

    /// Stores the attribute of a new op: names go into the string pool, constants and macc
    /// terms into the constant pool.
    fn store_attr(&mut self, m: WModuleId, attr: Attr<'_>) -> [u32; 2] {
        match attr {
            Attr::Plain(a) => a,
            Attr::Port(name, kind) => {
                let same = self.ports[m.index()]
                    .iter()
                    .filter(|p| *self.ops_kind.get(**p) == kind)
                    .count();
                let index = u32::try_from(same).unwrap_or(NONE);
                [self.intern(name), index]
            }
            Attr::Const(bits) => self.push_pool(bits.words()),
            Attr::Inst(callee, name) => [callee.raw(), self.intern(name)],
            Attr::Seq(flags, name) => [flags, self.intern(name)],
            Attr::Macc(words) => self.push_pool(&words),
        }
    }

    /// Appends `words` to the constant pool and gives their range, the attribute of a constant
    /// or a macc.
    pub(crate) fn push_pool(&mut self, words: &[u32]) -> [u32; 2] {
        let start = self.consts_words.len();
        for w in words {
            self.consts_words.push(*w);
        }
        [start, self.consts_words.len() - start]
    }

    /// Turns the live op `op` into the `macc` that `spec` describes, keeping its `OpId`, its
    /// result `ValueId` (so every reader stays), its region tag and its source span. The new op
    /// has one result of the type of the old one. The old op is an `add`, `sub`, `mul`, `neg`,
    /// `shl`, `zext`, `sext` or `macc` (the roots of an addend tree; none of them may have an
    /// anchor, `WRD0156`), the new op is a `macc`. A failing call changes nothing. Only a
    /// direct read of the result of `op` by the new operands is refused here; a cycle through
    /// other ops is found by `verify`.
    ///
    /// # Errors
    /// `WRD0003` on a golden value, `WRD0103` for a killed op or a missing operand, `WRD0002`
    /// when the old kind is none of the list or the spec is no `macc`, `WRD0101` when the
    /// result type differs from the old one, `WRD0104` when an operand is the result of `op`,
    /// and the errors of `add_op` for the spec.
    pub fn rewrite_op(&mut self, op: OpId, spec: OpSpec<'_>) -> Result<(), Diagnostic> {
        self.check_editable()?;
        if op.raw() >= self.ops_alive.len() || !*self.ops_alive.get(op.raw()) {
            return Err(err(WRD0103, format!("{op} does not exist or is killed")));
        }
        let m = self.op_module(op);
        let old = self.op_kind(op);
        let shape = self.plan(m, &spec)?;
        if !rewritable(old) || shape.kind != OpKind::Macc {
            return Err(err(
                WRD0002,
                format!(
                    "rewrite_op: {} to {} is not a rewrite of an addend root into a macc",
                    old.name(),
                    shape.kind.name()
                ),
            ));
        }
        let res = ValueId::new(self.op_results(op).start);
        if shape.results.len() != 1 || shape.results[0] != self.value_ty(res) {
            return Err(err(
                WRD0101,
                format!(
                    "rewrite_op: {op} has type {}, the new op makes {:?}",
                    self.value_ty(res),
                    shape.results
                ),
            ));
        }
        if shape.args.contains(&res) {
            return Err(err(
                WRD0104,
                format!("rewrite_op: {op} would read its own result"),
            ));
        }
        if let Some(a) = shape.args.iter().find(|a| self.value_ty(**a).is_array()) {
            return Err(err(
                WRD0142,
                format!(
                    "{}: operand {a} is an array, and this op reads integers only",
                    shape.kind.name()
                ),
            ));
        }
        let attr = self.store_attr(m, shape.attr);
        let start = self.args_value.len();
        for a in &shape.args {
            self.args_value.push(a.raw());
        }
        self.ops_args
            .set(op.raw(), [start, self.args_value.len() - start]);
        self.ops_attr.set(op.raw(), attr);
        self.ops_kind.set(op.raw(), shape.kind);
        Ok(())
    }

    /// Adds an op without checking its operands: the building block of `add_op` and of the
    /// text parser. `attr` is stored as given, so names and constants are already in the
    /// pools. `results` holds the type of each result value. A port op joins the ports of
    /// its module.
    ///
    /// # Panics
    /// Panics when `m` is not a module of this value.
    #[allow(
        clippy::too_many_arguments,
        reason = "one argument per column of an op"
    )]
    pub(crate) fn add_op_unchecked(
        &mut self,
        m: WModuleId,
        kind: OpKind,
        args: &[ValueId],
        attr: [u32; 2],
        results: &[Ty],
        dp_region: Option<DpRegionId>,
        span: Option<SrcSpan<'_>>,
    ) -> OpId {
        let start = self.args_value.len();
        for a in args {
            self.args_value.push(a.raw());
        }
        let first = self.values_op.len();
        let id = self.ops_alive.len();
        for w in results {
            self.values_op.push(id);
            let (width, elem) = w.stored();
            self.values_width.push(width);
            self.values_elem.push(elem);
        }
        self.ops_args.push([start, self.args_value.len() - start]);
        self.ops_results.push([first, self.values_op.len() - first]);
        self.ops_attr.push(attr);
        self.ops_kind.push(kind);
        self.ops_module.push(m.raw());
        self.ops_dp_region.push(dp_region);
        self.ops_anchor.push(crate::undef::NONE_WORDS);
        if let Some(s) = span {
            let file = self.intern(s.file);
            self.ops_span.push([s.start, s.end]);
            self.ops_span_file.push(file);
        } else {
            self.ops_span.push([0, 0]);
            self.ops_span_file.push(NONE);
        }
        self.ops_alive.push(true);
        Arc::make_mut(&mut Arc::make_mut(&mut self.mod_ops)[m.index()]).push(id);
        if matches!(kind, OpKind::Input | OpKind::Output) {
            Arc::make_mut(&mut self.ports)[m.index()].push(id);
        }
        OpId::new(id)
    }

    /// The live port ops of a module of the given kind, in port order.
    pub(crate) fn port_ops(&self, m: WModuleId, kind: OpKind) -> Vec<OpId> {
        self.ports[m.index()]
            .iter()
            .copied()
            .map(OpId::new)
            .filter(|p| self.is_alive(*p) && self.op_kind(*p) == kind)
            .collect()
    }

    /// A library module takes no body op (`WRD0118`), and the output form of one kind of module
    /// does not go into the other (`WRD0119`).
    fn check_library_form(&self, m: WModuleId, spec: &OpSpec<'_>) -> Result<(), Diagnostic> {
        let library = self.is_library(m);
        let name = self.module_name(m);
        match spec {
            OpSpec::Input { .. } => {}
            OpSpec::LibraryOutput { .. } if library => {}
            OpSpec::LibraryOutput { .. } => {
                return Err(err(
                    WRD0119,
                    format!(
                        "module {name:?} is not a library module, so it has no driverless output"
                    ),
                ));
            }
            OpSpec::Output { .. } if library => {
                return Err(err(
                    WRD0119,
                    format!("library module {name:?} takes driverless outputs only"),
                ));
            }
            _ if library => {
                return Err(err(
                    WRD0118,
                    format!("library module {name:?} takes no op except ports"),
                ));
            }
            _ => {}
        }
        Ok(())
    }

    /// The width of an output port: the width of its driver, or of its own result in a library
    /// module.
    pub(crate) fn port_width(&self, output: OpId) -> u32 {
        if self.is_library(self.op_module(output)) {
            self.value_width(ValueId::new(self.op_results(output).start))
        } else {
            self.op_args(output)
                .first()
                .map_or(0, |v| self.value_width(*v))
        }
    }

    /// Applies the local rules of an op spec.
    #[allow(clippy::too_many_lines, reason = "one arm per op form")]
    fn plan<'s>(&self, m: WModuleId, spec: &OpSpec<'s>) -> Result<Shape<'s>, Diagnostic> {
        match *spec {
            OpSpec::Input { name, width } => {
                let w = result_width("word.input", u64::from(width))?;
                Ok(Shape {
                    kind: OpKind::Input,
                    args: vec![],
                    attr: Attr::Port(name, OpKind::Input),
                    results: vec![Ty::Int(w)],
                })
            }
            OpSpec::Output { name, value } => {
                self.live_in(m, value)?;
                Ok(Shape {
                    kind: OpKind::Output,
                    args: vec![value],
                    attr: Attr::Port(name, OpKind::Output),
                    results: vec![],
                })
            }
            OpSpec::LibraryOutput { name, width, deps } => {
                let w = result_width("word.output", u64::from(width))?;
                for (k, d) in deps.iter().enumerate() {
                    self.live_in(m, *d)?;
                    let from_input = self.op_kind(self.value_op(*d)) == OpKind::Input;
                    let ascending = k == 0 || deps[k - 1].raw() < d.raw();
                    if !from_input || !ascending {
                        return Err(err(
                            WRD0119,
                            format!(
                                "{name:?} of library module {:?} depends on {d}, which is not an input after the previous one",
                                self.module_name(m)
                            ),
                        ));
                    }
                }
                Ok(Shape {
                    kind: OpKind::Output,
                    args: deps.to_vec(),
                    attr: Attr::Port(name, OpKind::Output),
                    results: vec![Ty::Int(w)],
                })
            }
            OpSpec::Const(bits) => {
                let w = result_width("word.const", u64::from(bits.width()))?;
                Ok(Shape {
                    kind: OpKind::Const,
                    args: vec![],
                    attr: Attr::Const(bits),
                    results: vec![Ty::Int(w)],
                })
            }
            OpSpec::Undef { width } => {
                let w = result_width("word.undef", u64::from(width))?;
                Ok(Shape::plain(OpKind::Undef, vec![], [0, 0], w))
            }
            OpSpec::ConstArray { bits, elem } => {
                let w = result_width("word.const", u64::from(bits.width()))?;
                let Some(ty) = Ty::from_stored(w, elem).filter(|t| t.is_array()) else {
                    return Err(err(
                        WRD0143,
                        format!("word.const: {w} bits are not an array of {elem}-bit elements"),
                    ));
                };
                Ok(Shape {
                    kind: OpKind::Const,
                    args: vec![],
                    attr: Attr::Const(bits),
                    results: vec![ty],
                })
            }
            OpSpec::Freeze { a } => {
                self.live_in(m, a)?;
                Ok(Shape::typed(
                    OpKind::Freeze,
                    vec![a],
                    [0, 0],
                    self.value_ty(a),
                ))
            }
            OpSpec::ArrayCreate { args } => {
                let widths = args
                    .iter()
                    .map(|a| self.live_in(m, *a))
                    .collect::<Result<Vec<_>, _>>()?;
                let Some(&elem) = widths.first() else {
                    return Err(err(
                        WRD0102,
                        "word.array_create takes at least 1 element, got 0",
                    ));
                };
                if args.iter().any(|a| self.value_ty(*a).is_array()) {
                    return Err(err(WRD0142, "word.array_create: an element is an array"));
                }
                if widths.iter().any(|w| *w != elem) {
                    return Err(err(
                        WRD0101,
                        format!("word.array_create: element widths differ: {widths:?}"),
                    ));
                }
                let len = u32::try_from(widths.len()).unwrap_or(u32::MAX);
                let Some(ty) = Ty::array(len, elem) else {
                    return Err(err(
                        WRD0143,
                        format!(
                            "word.array_create: {len} elements of {elem} bits are more than {MAX_WIDTH} bits"
                        ),
                    ));
                };
                Ok(Shape::typed(OpKind::ArrayCreate, args.to_vec(), [0, 0], ty))
            }
            OpSpec::ArrayGet { a, i } => {
                self.live_in(m, a)?;
                self.live_in(m, i)?;
                let (Ty::Array { elem, .. }, Ty::Int(_)) = (self.value_ty(a), self.value_ty(i))
                else {
                    return Err(err(
                        WRD0101,
                        "word.array_get: the operands are an array and an integer index",
                    ));
                };
                Ok(Shape::plain(OpKind::ArrayGet, vec![a, i], [0, 0], elem))
            }
            OpSpec::ArrayInject { a, i, v } => {
                self.live_in(m, a)?;
                self.live_in(m, i)?;
                self.live_in(m, v)?;
                let (ta, ti, tv) = (self.value_ty(a), self.value_ty(i), self.value_ty(v));
                let ok = matches!((ta, ti, tv), (Ty::Array { elem, .. }, Ty::Int(_), Ty::Int(w)) if w == elem);
                if !ok {
                    return Err(err(
                        WRD0101,
                        format!(
                            "word.array_inject: operand types {ta}, {ti}, {tv}: an array, an integer index and an element"
                        ),
                    ));
                }
                Ok(Shape::typed(OpKind::ArrayInject, vec![a, i, v], [0, 0], ta))
            }
            OpSpec::Bitcast { a, to } => {
                let wa = self.live_in(m, a)?;
                if Ty::from_stored(to.stored().0, to.stored().1) != Some(to) {
                    return Err(err(
                        WRD0143,
                        format!("word.bitcast: the type {to} is not a valid type"),
                    ));
                }
                if wa != to.bits() {
                    return Err(err(
                        WRD0101,
                        format!(
                            "word.bitcast: the operand has {wa} bits, the type {to} has {}",
                            to.bits()
                        ),
                    ));
                }
                Ok(Shape::typed(OpKind::Bitcast, vec![a], [0, 0], to))
            }
            OpSpec::Nary { kind, args } => self.plan_nary(m, kind, args),
            OpSpec::Icmp { pred, a, b } => {
                let (wa, wb) = (self.live_in(m, a)?, self.live_in(m, b)?);
                if wa != wb {
                    return Err(err(
                        WRD0101,
                        format!("word.icmp: operands have widths {wa} and {wb}"),
                    ));
                }
                Ok(Shape::plain(
                    OpKind::Icmp,
                    vec![a, b],
                    [u32::from(pred.code()), 0],
                    1,
                ))
            }
            OpSpec::Extract { a, low, width } => {
                let wa = self.live_in(m, a)?;
                let w = result_width("word.extract", u64::from(width))?;
                if u64::from(low) + u64::from(w) > u64::from(wa) {
                    return Err(err(
                        WRD0109,
                        format!("word.extract: bits {low}+{w} are outside the {wa}-bit operand"),
                    ));
                }
                Ok(Shape::plain(OpKind::Extract, vec![a], [low, 0], w))
            }
            OpSpec::Shiftx { a, start, width } => {
                self.live_in(m, a)?;
                self.live_in(m, start)?;
                let w = result_width("word.shiftx", u64::from(width))?;
                Ok(Shape::plain(OpKind::Shiftx, vec![a, start], [0, 0], w))
            }
            OpSpec::Macc { terms, width } => {
                let w = result_width("word.macc", u64::from(width))?;
                let mut shapes = Vec::with_capacity(terms.len());
                for t in terms {
                    let wa = self.live_in(m, t.a)?;
                    let wb = t.b.map(|b| self.live_in(m, b)).transpose()?;
                    shapes.push(crate::macc::TermShape {
                        ext: t.ext,
                        shift: t.shift,
                        wa,
                        wb,
                    });
                }
                if let Some((code, msg)) = crate::macc::faults(w, &shapes).into_iter().next() {
                    return Err(err(code, msg));
                }
                Ok(
                    Shape::plain(OpKind::Macc, crate::macc::operands(terms), [0, 0], w)
                        .with_attr(Attr::Macc(crate::macc::encode(terms))),
                )
            }
            OpSpec::Replicate { a, count } => {
                let wa = self.live_in(m, a)?;
                if count == 0 {
                    return Err(err(WRD0109, "word.replicate: the count must be at least 1"));
                }
                let w = result_width("word.replicate", u64::from(wa) * u64::from(count))?;
                Ok(Shape::plain(OpKind::Replicate, vec![a], [count, 0], w))
            }
            OpSpec::Ext { kind, a, width } => {
                if !matches!(kind, OpKind::Zext | OpKind::Sext) {
                    return Err(err(WRD0002, format!("{} is not an extension", kind.name())));
                }
                let wa = self.live_in(m, a)?;
                let w = result_width(kind.name(), u64::from(width))?;
                if w <= wa {
                    return Err(err(
                        WRD0101,
                        format!(
                            "{}: result width {w} must exceed the operand width {wa}",
                            kind.name()
                        ),
                    ));
                }
                Ok(Shape::plain(kind, vec![a], [0, 0], w))
            }
            OpSpec::Mux { sel, t, f } => {
                let (ws, wt, wf) = (
                    self.live_in(m, sel)?,
                    self.live_in(m, t)?,
                    self.live_in(m, f)?,
                );
                if self.value_ty(sel).is_array() {
                    return Err(err(WRD0142, "word.mux: the select is an array"));
                }
                if ws != 1 {
                    return Err(err(WRD0101, format!("word.mux: the select has width {ws}")));
                }
                if wt != wf || self.value_ty(t) != self.value_ty(f) {
                    return Err(err(
                        WRD0101,
                        format!(
                            "word.mux: data have types {} and {}",
                            self.value_ty(t),
                            self.value_ty(f)
                        ),
                    ));
                }
                Ok(Shape::typed(
                    OpKind::Mux,
                    vec![sel, t, f],
                    [0, 0],
                    self.value_ty(t),
                ))
            }
            OpSpec::OnehotMux { sel, data } => {
                let ws = self.live_in(m, sel)?;
                let widths = data
                    .iter()
                    .map(|d| self.live_in(m, *d))
                    .collect::<Result<Vec<_>, _>>()?;
                if widths.len() < 2 {
                    return Err(err(
                        WRD0102,
                        format!(
                            "word.onehot_mux takes at least 2 data values, got {}",
                            widths.len()
                        ),
                    ));
                }
                if u64::from(ws) != widths.len() as u64 {
                    return Err(err(
                        WRD0101,
                        format!(
                            "word.onehot_mux: the select has width {ws} but there are {} data values",
                            widths.len()
                        ),
                    ));
                }
                if widths.iter().any(|w| *w != widths[0]) {
                    return Err(err(WRD0101, "word.onehot_mux: data widths differ"));
                }
                let mut args = vec![sel];
                args.extend_from_slice(data);
                Ok(Shape::plain(OpKind::OnehotMux, args, [0, 0], widths[0]))
            }
            OpSpec::Tristate { en, data } => {
                let (we, wd) = (self.live_in(m, en)?, self.live_in(m, data)?);
                if we != 1 {
                    return Err(err(
                        WRD0101,
                        format!("word.tristate: the enable has width {we}"),
                    ));
                }
                Ok(Shape::plain(OpKind::Tristate, vec![en, data], [0, 0], wd))
            }
            OpSpec::Memory { name, rows, width } => {
                let Some(ty) = Ty::array(rows, width) else {
                    return Err(err(
                        WRD0143,
                        format!(
                            "word.memory: {rows} rows of {width} bits are not between 1 and {MAX_WIDTH} bits in all"
                        ),
                    ));
                };
                Ok(Shape {
                    kind: OpKind::Memory,
                    args: vec![],
                    attr: Attr::Seq(0, name),
                    results: vec![ty],
                })
            }
            OpSpec::ReadPort { mem, addr } => {
                self.live_in(m, mem)?;
                self.live_in(m, addr)?;
                let Ty::Array { elem, .. } = self.memory_ty(mem)? else {
                    unreachable!("memory_ty gives arrays");
                };
                if self.op_kind(self.value_op(addr)) == OpKind::Memory {
                    return Err(err(
                        WRD0150,
                        format!("word.read_port: the address {addr} is the value of a memory"),
                    ));
                }
                if self.value_ty(addr).is_array() {
                    return Err(err(WRD0142, "word.read_port: the address is an array"));
                }
                Ok(Shape::plain(
                    OpKind::ReadPort,
                    vec![mem, addr],
                    [0, 0],
                    elem,
                ))
            }
            OpSpec::WritePort {
                mem,
                clk,
                addr,
                en,
                data,
                mask,
                priority,
            } => {
                let vals = [clk, addr, en, data, mask];
                let widths = vals
                    .iter()
                    .map(|v| self.live_in(m, *v))
                    .collect::<Result<Vec<_>, _>>()?;
                self.live_in(m, mem)?;
                let Ty::Array { elem, .. } = self.memory_ty(mem)? else {
                    unreachable!("memory_ty gives arrays");
                };
                if let Some(v) = vals
                    .iter()
                    .find(|v| self.op_kind(self.value_op(**v)) == OpKind::Memory)
                {
                    return Err(err(
                        WRD0150,
                        format!("word.write_port: operand {v} is the value of a memory"),
                    ));
                }
                if vals.iter().any(|v| self.value_ty(*v).is_array()) {
                    return Err(err(
                        WRD0142,
                        "word.write_port: the clock, address, enable, data or mask is an array",
                    ));
                }
                if widths[0] != 1 || widths[2] != 1 || widths[3] != elem || widths[4] != elem {
                    return Err(err(
                        WRD0101,
                        format!(
                            "word.write_port: the clock, enable, data and mask have widths {}, {}, {} and {}; a clock and an enable have 1 bit, data and mask the {elem} bits of a row",
                            widths[0], widths[2], widths[3], widths[4]
                        ),
                    ));
                }
                Ok(Shape {
                    kind: OpKind::WritePort,
                    args: vec![mem, clk, addr, en, data, mask],
                    attr: Attr::Plain([priority, 0]),
                    results: vec![],
                })
            }
            OpSpec::Reg {
                name,
                clk,
                d,
                en,
                reset,
            } => self.plan_reg(m, name, clk, d, en, reset),
            OpSpec::Latch { name, en, d } => {
                let (we, wd) = (self.live_in(m, en)?, self.live_in(m, d)?);
                let wd_ty = Ty::Int(wd);
                if we != 1 {
                    return Err(err(
                        WRD0101,
                        format!("word.latch: the enable has width {we}"),
                    ));
                }
                Ok(Shape {
                    kind: OpKind::Latch,
                    args: vec![en, d],
                    attr: Attr::Seq(0, name),
                    results: vec![wd_ty],
                })
            }
            OpSpec::ClockGate { name, clk, en, te } => {
                for (n, v) in [("clk", clk), ("en", en), ("te", te)] {
                    let w = self.live_in(m, v)?;
                    if w != 1 {
                        return Err(err(WRD0101, format!("word.clock_gate: {n} has width {w}")));
                    }
                }
                Ok(Shape {
                    kind: OpKind::ClockGate,
                    args: vec![clk, en, te],
                    attr: Attr::Seq(0, name),
                    results: vec![Ty::Int(1)],
                })
            }
            OpSpec::Inst { callee, name, args } => self.plan_inst(m, callee, name, args),
        }
    }

    fn plan_nary<'s>(
        &self,
        m: WModuleId,
        kind: OpKind,
        args: &[ValueId],
    ) -> Result<Shape<'s>, Diagnostic> {
        let (min, max) = match kind {
            OpKind::Add | OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Concat => {
                (2, usize::MAX)
            }
            OpKind::Sub
            | OpKind::Mul
            | OpKind::DivU
            | OpKind::DivS
            | OpKind::ModU
            | OpKind::ModS
            | OpKind::Shl
            | OpKind::ShrU
            | OpKind::ShrS => (2, 2),
            OpKind::Neg | OpKind::Not | OpKind::AndR | OpKind::OrR | OpKind::XorR => (1, 1),
            _ => {
                return Err(err(
                    WRD0002,
                    format!("{} has no operand-list form", kind.name()),
                ));
            }
        };
        let widths = args
            .iter()
            .map(|a| self.live_in(m, *a))
            .collect::<Result<Vec<_>, _>>()?;
        if widths.len() < min || widths.len() > max {
            let want = if min == max {
                format!("exactly {min}")
            } else {
                format!("at least {min}")
            };
            return Err(err(
                WRD0102,
                format!(
                    "{} takes {want} operands, got {}",
                    kind.name(),
                    widths.len()
                ),
            ));
        }
        let result = match kind {
            OpKind::Concat => result_width(
                kind.name(),
                widths.iter().map(|w| u64::from(*w)).sum::<u64>(),
            )?,
            OpKind::AndR | OpKind::OrR | OpKind::XorR => 1,
            _ => {
                if widths.iter().any(|w| *w != widths[0]) {
                    return Err(err(
                        WRD0101,
                        format!("{}: operand widths differ: {widths:?}", kind.name()),
                    ));
                }
                widths[0]
            }
        };
        Ok(Shape::plain(kind, args.to_vec(), [0, 0], result))
    }

    fn plan_reg<'s>(
        &self,
        m: WModuleId,
        name: &'s str,
        clk: ValueId,
        d: ValueId,
        en: Option<ValueId>,
        reset: Option<crate::op::Reset>,
    ) -> Result<Shape<'s>, Diagnostic> {
        self.live_in(m, clk)?;
        self.live_in(m, d)?;
        let wd_ty = self.value_ty(d);
        let mut args = vec![clk, d];
        let mut flags = 0;
        let one_bit = |what: &str, v: ValueId| -> Result<(), Diagnostic> {
            let w = self.live_in(m, v)?;
            if self.value_ty(v).is_array() {
                return Err(err(WRD0142, format!("word.reg: {what} is an array")));
            }
            if w == 1 {
                Ok(())
            } else {
                Err(err(WRD0101, format!("word.reg: {what} has width {w}")))
            }
        };
        one_bit("clk", clk)?;
        if let Some(en) = en {
            one_bit("en", en)?;
            args.push(en);
            flags |= REG_ENABLE;
        }
        if let Some(r) = reset {
            one_bit("rst", r.signal)?;
            self.live_in(m, r.value)?;
            if self.value_ty(r.value) != wd_ty {
                return Err(err(
                    WRD0101,
                    format!(
                        "word.reg: reset value has type {}, data has type {wd_ty}",
                        self.value_ty(r.value)
                    ),
                ));
            }
            if r.kind == ResetKind::Async && !self.is_const_value(r.value) {
                return Err(err(
                    WRD0109,
                    "word.reg: an asynchronous reset value must be the result of a word.const op",
                ));
            }
            args.push(r.signal);
            args.push(r.value);
            flags |= REG_RESET;
            match r.kind {
                ResetKind::Async => flags |= REG_ASYNC,
                ResetKind::SyncEn => flags |= REG_EN_FIRST,
                ResetKind::Sync => {}
            }
        }
        check_reg_flags(flags)?;
        Ok(Shape {
            kind: OpKind::Reg,
            args,
            attr: Attr::Seq(flags, name),
            results: vec![wd_ty],
        })
    }

    fn plan_inst<'s>(
        &self,
        m: WModuleId,
        callee: WModuleId,
        name: &'s str,
        args: &[ValueId],
    ) -> Result<Shape<'s>, Diagnostic> {
        self.check_module(callee)?;
        let widths = args
            .iter()
            .map(|a| self.live_in(m, *a))
            .collect::<Result<Vec<_>, _>>()?;
        let inputs = self.port_ops(callee, OpKind::Input);
        if inputs.len() != widths.len() {
            return Err(err(
                WRD0106,
                format!(
                    "instance {name:?} has {} arguments, {} ({callee}) has {} inputs",
                    widths.len(),
                    self.module_name(callee),
                    inputs.len()
                ),
            ));
        }
        for (i, (input, w)) in inputs.iter().zip(&widths).enumerate() {
            let want = self.value_width(ValueId::new(self.op_results(*input).start));
            if want != *w {
                return Err(err(
                    WRD0106,
                    format!(
                        "instance {name:?}: argument {i} has width {w}, the input has width {want}"
                    ),
                ));
            }
        }
        let results = self
            .port_ops(callee, OpKind::Output)
            .iter()
            .map(|o| Ty::Int(self.port_width(*o)))
            .collect();
        Ok(Shape {
            kind: OpKind::Inst,
            args: args.to_vec(),
            attr: Attr::Inst(callee, name),
            results,
        })
    }

    // ----- edits -----

    /// Replaces operand `i` of `op` by `v`, which must have the same width.
    ///
    /// # Errors
    /// `WRD0103` when the op or `v` is missing or dead, or the op has no operand `i`;
    /// `WRD0101` when the width differs; `WRD0109` when the operand is the reset value of an
    /// asynchronous register and `v` is not the result of a `word.const` op.
    pub fn set_arg(&mut self, op: OpId, i: u32, v: ValueId) -> Result<(), Diagnostic> {
        self.check_editable()?;
        if op.raw() >= self.ops_alive.len() || !self.is_alive(op) {
            return Err(err(WRD0103, format!("{op} does not exist or was killed")));
        }
        let [start, count] = *self.ops_args.get(op.raw());
        if i >= count {
            return Err(err(
                WRD0103,
                format!("{op} has {count} operands, so it has no operand {i}"),
            ));
        }
        let new = self.live_in(self.op_module(op), v)?;
        let old_v = ValueId::new(*self.args_value.get(start + i));
        let old = self.value_width(old_v);
        if new != old || self.value_ty(old_v) != self.value_ty(v) {
            return Err(err(
                WRD0101,
                format!(
                    "operand {i} of {op} has type {}, {v} has type {}",
                    self.value_ty(old_v),
                    self.value_ty(v)
                ),
            ));
        }
        if self.is_async_reset_value(op, i) && !self.is_const_value(v) {
            return Err(err(
                WRD0109,
                format!(
                    "{v} is not the result of a word.const op, as the reset value of {op} must be"
                ),
            ));
        }
        self.args_value.set(start + i, v.raw());
        Ok(())
    }

    /// Gives the register `op` the data `d`, the enable `en` and the reset `reset`, with the
    /// same checks as `add_op`. The clock, the name, the op and its result stay, so every
    /// reader of the register still reads it.
    ///
    /// # Errors
    /// `WRD0103` when `op` is missing, dead or not a `word.reg`, or an operand is missing, dead
    /// or of another module; `WRD0101` for a width rule; `WRD0109` for an asynchronous reset
    /// value that is not constant; `WRD0122` for a reset under the enable without an enable.
    /// A failing call changes nothing.
    pub fn set_reg_controls(
        &mut self,
        op: OpId,
        d: ValueId,
        en: Option<ValueId>,
        reset: Option<crate::op::Reset>,
    ) -> Result<(), Diagnostic> {
        self.check_editable()?;
        if op.raw() >= self.ops_alive.len() || !self.is_alive(op) || self.op_kind(op) != OpKind::Reg
        {
            return Err(err(
                WRD0103,
                format!("{op} does not exist, was killed or is not a word.reg"),
            ));
        }
        let m = self.op_module(op);
        let clk = ValueId::new(*self.args_value.get(self.ops_args.get(op.raw())[0]));
        let name = self.op_attr(op)[1];
        let name_text = self.str(StrId::new(name)).to_owned();
        let shape = self.plan_reg(m, &name_text, clk, d, en, reset)?;
        let width = self.value_ty(ValueId::new(self.op_results(op).start));
        if shape.results != [width] {
            return Err(err(
                WRD0101,
                format!(
                    "word.reg {op}: data has width {}, the register has width {width}",
                    self.value_width(d)
                ),
            ));
        }
        let Attr::Seq(flags, _) = shape.attr else {
            return Err(err(WRD0103, format!("{op}: not a register shape")));
        };
        let flags = flags | (self.op_attr(op)[0] & REG_KEEP);
        let start = self.args_value.len();
        for a in &shape.args {
            self.args_value.push(a.raw());
        }
        self.ops_args
            .set(op.raw(), [start, self.args_value.len() - start]);
        self.ops_attr.set(op.raw(), [flags, name]);
        Ok(())
    }

    /// Makes every live op that reads `old` read `new`. Returns the number of operands
    /// changed. Nothing changes when the call fails.
    ///
    /// # Errors
    /// `WRD0103` when a value is missing or dead, `WRD0101` when the widths differ, `WRD0109`
    /// when `new` would become the asynchronous reset value of a register and is not the
    /// result of a `word.const` op.
    pub fn replace_uses(&mut self, old: ValueId, new: ValueId) -> Result<u32, Diagnostic> {
        self.check_editable()?;
        let wo = self.live_value(old)?;
        let wn = self.live_in(self.op_module(self.value_op(old)), new)?;
        if wo != wn || self.value_ty(old) != self.value_ty(new) {
            return Err(err(
                WRD0101,
                format!(
                    "{old} has type {}, {new} has type {}",
                    self.value_ty(old),
                    self.value_ty(new)
                ),
            ));
        }
        if old == new {
            return Ok(0);
        }
        let new_is_const = self.is_const_value(new);
        let mut slots = Vec::new();
        let owner = self.op_module(self.value_op(old));
        for o in self.mod_ops[owner.index()].iter().copied() {
            if !*self.ops_alive.get(o) {
                continue;
            }
            let op = OpId::new(o);
            let [start, count] = *self.ops_args.get(o);
            for j in 0..count {
                if *self.args_value.get(start + j) != old.raw() {
                    continue;
                }
                if !new_is_const && self.is_async_reset_value(op, j) {
                    return Err(err(
                        WRD0109,
                        format!(
                            "{new} is not the result of a word.const op, as the reset value of {op} must be"
                        ),
                    ));
                }
                slots.push(start + j);
            }
        }
        for s in &slots {
            self.args_value.set(*s, new.raw());
        }
        Ok(u32::try_from(slots.len()).unwrap_or(u32::MAX))
    }

    /// Makes every live op that reads a key of `map` read its value instead, in one pass over
    /// the operand pool. Returns the number of operands changed. Nothing changes when the
    /// call fails.
    ///
    /// # Errors
    /// `WRD0103` when a value is missing or dead, when a new value is not in the module of
    /// the old one, or when a key is also a value of the map (a chain: apply it with one call
    /// per link). `WRD0101` when a pair has two widths. `WRD0109` when a new value would
    /// become the asynchronous reset value of a register and is not the result of a
    /// `word.const` op.
    pub fn replace_uses_map(
        &mut self,
        map: &BTreeMap<ValueId, ValueId>,
    ) -> Result<u32, Diagnostic> {
        self.check_editable()?;
        let mut to: HashMap<u32, u32> = HashMap::with_capacity(map.len());
        let mut owners: BTreeSet<u32> = BTreeSet::new();
        for (old, new) in map {
            let wo = self.live_value(*old)?;
            let om = self.op_module(self.value_op(*old));
            owners.insert(om.raw());
            let wn = self.live_in(om, *new)?;
            if wo != wn || self.value_ty(*old) != self.value_ty(*new) {
                return Err(err(
                    WRD0101,
                    format!(
                        "{old} has type {}, {new} has type {}",
                        self.value_ty(*old),
                        self.value_ty(*new)
                    ),
                ));
            }
            to.insert(old.raw(), new.raw());
        }
        if let Some((old, new)) = map
            .iter()
            .find(|(_, new)| to.contains_key(&new.raw()))
            .map(|(o, n)| (*o, *n))
        {
            return Err(err(
                WRD0103,
                format!("{new} is the replacement of {old} and is also replaced: a chain"),
            ));
        }
        let mut slots = Vec::new();
        for o in owners
            .iter()
            .flat_map(|m| self.mod_ops[*m as usize].iter().copied())
        {
            if !*self.ops_alive.get(o) {
                continue;
            }
            let op = OpId::new(o);
            let [start, count] = *self.ops_args.get(o);
            for j in 0..count {
                let Some(&new) = to.get(self.args_value.get(start + j)) else {
                    continue;
                };
                if self.is_async_reset_value(op, j) && !self.is_const_value(ValueId::new(new)) {
                    return Err(err(
                        WRD0109,
                        format!(
                            "wval#{new} is not the result of a word.const op, as the reset value of {op} must be"
                        ),
                    ));
                }
                slots.push((start + j, new));
            }
        }
        for (slot, new) in &slots {
            self.args_value.set(*slot, *new);
        }
        Ok(u32::try_from(slots.len()).unwrap_or(u32::MAX))
    }

    /// Kills the ops of `cands` (of module `m`) that no live op outside the set reads, and the
    /// ops of `cands` that only those ops read: an op of the set is kept when a live op that is
    /// not in the set reads it, or a kept op does. The other ops of the set are killed, so a
    /// cycle of candidates that nothing else reads goes too.
    ///
    /// One scan of the module marks the candidates that a live non-candidate reads; a worklist
    /// then follows the operands of each kept candidate. The cost is the module once plus the
    /// operands of the kept candidates; the arrays are sized by the candidates.
    ///
    /// # Errors
    /// The errors of [`WordIr::kill_ops`].
    pub fn kill_unread_among(
        &mut self,
        m: WModuleId,
        mut cands: Vec<OpId>,
    ) -> Result<(), Diagnostic> {
        cands.sort_unstable();
        cands.dedup();
        if cands.is_empty() {
            return Ok(());
        }
        let ids: Vec<u32> = cands.iter().map(|c| c.raw()).collect();
        let rank = crate::rank::ValueRank::counted(ids, &self.probes.sparse);
        let mut kept = vec![false; cands.len()];
        let mut work: Vec<u32> = Vec::new();
        for op in self.ops_of(m) {
            if rank.rank(op.raw()).is_none() {
                self.mark_read_candidates(op, &rank, &mut kept, &mut work);
            }
        }
        while let Some(r) = work.pop() {
            let op = cands[r as usize];
            if self.is_alive(op) {
                self.mark_read_candidates(op, &rank, &mut kept, &mut work);
            }
        }
        let ops: Vec<OpId> = cands
            .iter()
            .zip(&kept)
            .filter(|(_, k)| !**k)
            .map(|(c, _)| *c)
            .collect();
        if ops.is_empty() {
            return Ok(());
        }
        self.kill_ops(&ops)
    }

    /// Marks the candidates whose results `op` reads and queues each one not yet kept.
    fn mark_read_candidates(
        &self,
        op: OpId,
        rank: &crate::rank::ValueRank,
        kept: &mut [bool],
        work: &mut Vec<u32>,
    ) {
        let [start, count] = *self.ops_args.get(op.raw());
        for j in 0..count {
            let v = *self.args_value.get(start + j);
            let owner = *self.values_op.get(v);
            if let Some(r) = rank.rank(owner)
                && !kept[r as usize]
            {
                kept[r as usize] = true;
                work.push(r);
            }
        }
    }

    /// Kills several ops with one pass over the operand pool. An op may be listed twice, and
    /// ops of the list may read each other. Nothing changes when the call fails.
    ///
    /// # Errors
    /// `WRD0103` when an op is missing or dead. `WRD0004` when an op of the list is a port.
    /// `WRD0001` when a live op outside the list still reads a result of an op of the list.
    pub fn kill_ops(&mut self, ops: &[OpId]) -> Result<(), Diagnostic> {
        self.check_editable()?;
        let mut dying_ids: Vec<u32> = Vec::with_capacity(ops.len());
        let mut dead_ids: Vec<u32> = Vec::new();
        let mut owners: BTreeSet<u32> = BTreeSet::new();
        for op in ops {
            if op.raw() >= self.ops_alive.len() || !self.is_alive(*op) {
                return Err(err(WRD0103, format!("{op} does not exist or was killed")));
            }
            self.check_not_port(*op)?;
            dying_ids.push(op.raw());
            owners.insert(self.op_module(*op).raw());
            dead_ids.extend(self.op_results(*op));
        }
        let dying = IdSet::new(&dying_ids, &self.probes.sparse);
        let dead_value = IdSet::new(&dead_ids, &self.probes.sparse);
        for o in owners
            .iter()
            .flat_map(|m| self.mod_ops[*m as usize].iter().copied())
        {
            if dying.contains(o) || !*self.ops_alive.get(o) {
                continue;
            }
            let [start, count] = *self.ops_args.get(o);
            for j in 0..count {
                let a = *self.args_value.get(start + j);
                if dead_value.contains(a) {
                    let owner = self.value_op(ValueId::new(a));
                    return Err(err(
                        WRD0001,
                        format!("{owner} still has a user: wop#{o} reads wval#{a}"),
                    ));
                }
            }
        }
        for op in ops {
            self.ops_alive.set(op.raw(), false);
        }
        Ok(())
    }

    /// Ports are never killed: input `i` must stay operand `i` of every instance.
    fn check_not_port(&self, op: OpId) -> Result<(), Diagnostic> {
        match self.op_kind(op) {
            OpKind::Input | OpKind::Output => {
                Err(err(WRD0004, format!("{op} is a port and cannot be killed")))
            }
            _ => Ok(()),
        }
    }

    /// Kills an op. Its row and its values stay, and their IDs are not reused.
    ///
    /// # Errors
    /// `WRD0103` when the op is missing or dead, `WRD0004` when it is a port, `WRD0001` when
    /// a live op other than itself still reads one of its results.
    pub fn kill_op(&mut self, op: OpId) -> Result<(), Diagnostic> {
        self.check_editable()?;
        if op.raw() >= self.ops_alive.len() || !self.is_alive(op) {
            return Err(err(WRD0103, format!("{op} does not exist or was killed")));
        }
        self.check_not_port(op)?;
        let results = self.op_results(op);
        let owner = self.op_module(op);
        for o in self.mod_ops[owner.index()].iter().copied() {
            if o == op.raw() || !*self.ops_alive.get(o) {
                continue;
            }
            let [start, count] = *self.ops_args.get(o);
            for j in 0..count {
                let a = *self.args_value.get(start + j);
                if results.contains(&a) {
                    return Err(err(
                        WRD0001,
                        format!("{op} still has a user: wop#{o} reads wval#{a}"),
                    ));
                }
            }
        }
        self.ops_alive.set(op.raw(), false);
        Ok(())
    }

    /// Removes the tag `r` from every op that has it. Returns the number of ops changed (0 on a
    /// golden value, which keeps its tags).
    pub fn clear_dp_region(&mut self, r: DpRegionId) -> u32 {
        self.retag_ops(r, None)
    }

    /// Gives every op tagged `from` the tag `into`. Returns the number of ops changed (0 on a
    /// golden value, which keeps its tags).
    pub fn merge_dp_region(&mut self, into: DpRegionId, from: DpRegionId) -> u32 {
        if into == from {
            return 0;
        }
        self.retag_ops(from, Some(into))
    }

    fn scan_retag_ops(
        &self,
        regions: &[DpRegionId],
        to: Option<DpRegionId>,
    ) -> (Vec<bool>, Vec<(u32, Option<DpRegionId>)>) {
        if self.role == Role::Golden || regions.is_empty() {
            return (vec![false; regions.len()], Vec::new());
        }
        let lookup = craft_db::DpRegionLookup::new(regions);
        let mut hits = vec![false; regions.len()];
        let edits = lookup.scan_column(&self.ops_dp_region, to, &mut hits);
        (hits, edits)
    }

    fn retag_ops(&mut self, from: DpRegionId, to: Option<DpRegionId>) -> u32 {
        let (_, edits) = self.scan_retag_ops(&[from], to);
        let n = u32::try_from(edits.len()).unwrap_or(u32::MAX);
        if !edits.is_empty() {
            self.ops_dp_region.set_sorted(&edits);
        }
        n
    }

    /// Clears every datapath region tag in `regions` in one pass over the IR, returning the
    /// updated IR when anything changed and a flag per region telling whether it appeared here.
    pub(crate) fn clear_dp_regions_batch(
        &self,
        regions: &[DpRegionId],
    ) -> (Option<WordIr>, Vec<bool>) {
        let (hits, edits) = self.scan_retag_ops(regions, None);
        if edits.is_empty() {
            return (None, hits);
        }
        let mut out = self.clone();
        out.ops_dp_region.set_sorted(&edits);
        (Some(out), hits)
    }

    // ----- comparison -----

    /// Whether `other` holds the same content: the same role, the same row counts, and on
    /// every live row the same values, with names and constants compared by content.
    #[must_use]
    pub fn content_eq(&self, other: &WordIr) -> bool {
        if self.role != other.role
            || self.modules_alive.len() != other.modules_alive.len()
            || self.ops_alive.len() != other.ops_alive.len()
            || self.values_op.len() != other.values_op.len()
        {
            return false;
        }
        let modules = (0..self.modules_alive.len()).all(|i| {
            let alive = *self.modules_alive.get(i);
            alive == *other.modules_alive.get(i)
                && self.modules_library.get(i) == other.modules_library.get(i)
                && (!alive
                    || self.module_name(WModuleId::new(i)) == other.module_name(WModuleId::new(i)))
        });
        let values = (0..self.values_op.len()).all(|i| {
            self.values_op.get(i) == other.values_op.get(i)
                && self.values_width.get(i) == other.values_width.get(i)
                && self.values_elem.get(i) == other.values_elem.get(i)
        });
        modules
            && values
            && (0..self.ops_alive.len()).all(|i| self.op_eq(other, OpId::new(i)))
            && self.wires_eq(other)
    }

    fn op_eq(&self, o: &WordIr, op: OpId) -> bool {
        let alive = self.is_alive(op);
        if alive != o.is_alive(op) {
            return false;
        }
        if !alive {
            return true;
        }
        let kind = self.op_kind(op);
        if kind != o.op_kind(op) {
            return false;
        }
        let (a, b) = (self.op_attr(op), o.op_attr(op));
        let same_text = |a: u32, b: u32| self.str(StrId::new(a)) == o.str(StrId::new(b));
        let attr_eq = match attr_form(kind) {
            AttrForm::Port => a[1] == b[1] && same_text(a[0], b[0]),
            AttrForm::Named | AttrForm::Inst => a[0] == b[0] && same_text(a[1], b[1]),
            // A place in the pool: compare what is there.
            AttrForm::Pool => self.pool_words(op) == o.pool_words(op),
            AttrForm::Numbers => a == b,
        };
        attr_eq
            && self.op_module(op) == o.op_module(op)
            && self.op_dp_region(op) == o.op_dp_region(op)
            && self.op_anchor(op) == o.op_anchor(op)
            && self.op_results(op) == o.op_results(op)
            && self.op_args(op) == o.op_args(op)
            && self.op_span(op) == o.op_span(op)
    }
}
