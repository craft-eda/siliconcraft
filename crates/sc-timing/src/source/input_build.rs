//! Paired packed-library and graph-input construction under one retained admission.
//!
//! The prepared source and its separate credit remain borrowed. This boundary
//! admits constructor heap layouts only; it exposes no source or graph consumer.
use std::collections::HashMap;
use std::fmt::{self, Write};
use std::mem::size_of;

use sc_api::diag::{Code, Diagnostic};
use sc_core::id::{InstId, LibCellId, NetId, PortId};
use sc_db::accounting::{AccountingError, fresh_hash_map_layout, fresh_vec_layout};
use sc_db::library::{Master, PinDirection};
use sc_db::{Design, MasterRef, PortDir};
use sc_kernel::{Job, JobChargeError};

use super::build::{BoundedWriter, FlatNetlist, PreparedNetlist, SourceFailureRef, formatted_len};
use super::{CellModel, GraphInput, PinKind, SrcCell, SrcNet, SrcPin, SrcPinRec};
use crate::codes::{BLOCK_PIN_NOT_PORT, BLOCK_PORT_BITS, INVARIANT, MULTI_DRIVER, PIN_NOT_IN_CELL};
use crate::delay::{
    AdmittedPacked, PackedAdmissionError, PackedBuildBounds, PackedBuildPlan, PackedFailureRef,
    PackedPlanError,
};

const NONE: u32 = u32::MAX;
const CANCELLED: &str = "job cancelled";
const BUDGET: &str = "work budget exhausted";
const DRIVER_INVARIANT: &str = "a net counts two drivers but has fewer";
type PinMap<'a> = HashMap<&'a str, (u16, PinDirection)>;
type MasterMap<'a> = HashMap<LibCellId, PinMap<'a>>;
/// The most port bits of a block the timer numbers: the pin number is a `u16` whose top bit
/// marks a driver pin (`graph::bidir::DRIVE_PIN`).
pub(crate) const MAX_BLOCK_PORT_BITS: u16 = 0x7FFF;
/// The ports of the blocks kept as cells: `(module, port name, bit)` to the position of the
/// port among those of its module and its direction.
type BlockPorts = HashMap<(u32, u32, i32), (u16, PinDirection)>;

/// Fixed inspection failure. Converting it to owned diagnostic text is a separate,
/// allocating caller operation. `MissingLibrary` has the TIM0108 meaning and text
/// `the design has no library set`.
#[derive(Clone, Copy, Debug)]
pub enum InputPlanError<'a> {
    /// Cancellation observed during inspection.
    Cancelled,
    /// A count or requested layout exceeded its address range.
    Overflow,
    /// The compiler or target has no audited allocation model.
    UnsupportedLayout,
    /// A successful prepared source has no library set, including port-only sources.
    MissingLibrary,
    /// The prepared source's existing failure, borrowed without copying its text.
    Source(SourceFailureRef<'a>),
}
impl From<AccountingError> for InputPlanError<'_> {
    fn from(e: AccountingError) -> Self {
        match e {
            AccountingError::UnsupportedLayout => Self::UnsupportedLayout,
            AccountingError::Overflow => Self::Overflow,
        }
    }
}
impl From<PackedPlanError> for InputPlanError<'_> {
    fn from(e: PackedPlanError) -> Self {
        match e {
            PackedPlanError::Cancelled => Self::Cancelled,
            PackedPlanError::Overflow => Self::Overflow,
            PackedPlanError::UnsupportedLayout => Self::UnsupportedLayout,
        }
    }
}

/// Failure before paired construction is admitted.
#[derive(Debug, PartialEq, Eq)]
pub enum InputAdmissionError<E> {
    /// Cancellation before the outer callback.
    Cancelled,
    /// The unchanged callback refusal.
    Refused(E),
}
/// Fixed storage failure, without an allocating diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputStorageError {
    /// The named fallible reservation failed.
    Allocation(&'static str),
    /// A write exceeded its inspected or reserved extent.
    Capacity(&'static str),
}
/// A failure whose owned payload remains behind the paired guard.
#[derive(Clone, Copy, Debug)]
pub enum InputFailureRef<'a> {
    /// Packing failed before the input walk began.
    Packed(PackedFailureRef<'a>),
    /// An ordinary source diagnostic with its complete text.
    Diagnostic(&'a Diagnostic),
    /// Fixed input-storage failure.
    Storage(InputStorageError),
}

/// Named simultaneous input and packed-constructor requested layouts, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputBuildBounds {
    /// Output pin backing.
    pub pins: usize,
    /// Output net backing, including each nested sink Vec header once.
    pub nets: usize,
    /// Output Lib-only cell backing.
    pub cells: usize,
    /// Sum of all nested sink backing.
    pub sinks: usize,
    /// Scratch counts for one reservation per sink vector.
    pub sink_counts: usize,
    /// Weak-driver pairs, including backing retained by their `IntoIter`.
    pub weak: usize,
    /// Second strong driver per net.
    pub second: usize,
    /// Strong driver counts.
    pub drivers: usize,
    /// Repeated touched-net entries for the original sort walk.
    pub touched: usize,
    /// Fresh master-to-pin-map table, bounded by all loaded masters.
    pub master_maps: usize,
    /// Sum of fresh pin-name map layouts for every loaded master.
    pub pin_maps: usize,
    /// Largest complete source or job error text.
    pub error_text: usize,
    /// Sum of all input fields above.
    pub input_peak: usize,
    /// Bound for packing the exact source library set.
    pub packed: PackedBuildBounds,
    /// Checked sum of `input_peak` and `packed.peak`.
    pub peak: usize,
    /// Upper bound for retained input, packed output and failure text.
    pub retained: usize,
    counts: Counts,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counts {
    pins: usize,
    nets: usize,
    cells: usize,
    masters: usize,
}

/// An allocation-free plan borrowing both the prepared source and its credit.
/// There is no external packed library, digest or identity argument.
///
/// ```compile_fail
/// use sc_timing::source::{build::PreparedNetlist,input_build::InputBuildPlan};
/// fn inject(source: &PreparedNetlist<'_, ()>, packed: &sc_timing::delay::PackedLib, job: &sc_kernel::Job) {
///     let _ = InputBuildPlan::inspect(source, packed, job);
/// }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{build::SourceBuildPlan,input_build::InputBuildPlan};
/// let job = sc_kernel::Job::default();
/// let snap = sc_db::Db::new().snapshot();
/// let plan;
/// { let prepared = SourceBuildPlan::inspect(&snap,&job).unwrap().materialize(&job, |_|Ok::<_,()>(())).unwrap();
///   plan = InputBuildPlan::inspect(&prepared,&job).unwrap(); }
/// let _ = plan.materialize(&job, |_|Ok::<_,()>(()));
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{build::SourceBuildPlan,input_build::InputBuildPlan};
/// let job = sc_kernel::Job::default();
/// let mut snap = sc_db::Db::new().snapshot();
/// let prepared = SourceBuildPlan::inspect(&snap,&job).unwrap().materialize(&job, |_|Ok::<_,()>(())).unwrap();
/// let plan = InputBuildPlan::inspect(&prepared,&job).unwrap();
/// snap.design.libs = None;
/// let _ = plan.materialize(&job, |_|Ok::<_,()>(()));
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{build::SourceBuildPlan,input_build::InputBuildPlan};
/// let job = sc_kernel::Job::default();
/// let snap = sc_db::Db::new().snapshot();
/// let prepared = SourceBuildPlan::inspect(&snap,&job).unwrap().materialize(&job, |_|Ok::<_,()>(())).unwrap();
/// let plan = InputBuildPlan::inspect(&prepared,&job).unwrap();
/// drop(snap);
/// let _ = plan.materialize(&job, |_|Ok::<_,()>(()));
/// ```
pub struct InputBuildPlan<'a> {
    source: SourceView<'a>,
    packed: PackedBuildPlan<'a>,
    bounds: InputBuildBounds,
}
fn add(a: usize, b: usize) -> Result<usize, InputPlanError<'static>> {
    a.checked_add(b).ok_or(InputPlanError::Overflow)
}
fn length(args: fmt::Arguments<'_>) -> Result<usize, InputPlanError<'static>> {
    formatted_len(args).map_err(|_| InputPlanError::Overflow)
}
fn inspect_check(job: &Job, stage: &'static str) -> Result<(), InputPlanError<'static>> {
    if crate::build::cancelled_at(job, stage) {
        Err(InputPlanError::Cancelled)
    } else {
        Ok(())
    }
}
impl<'a> InputBuildPlan<'a> {
    /// Inspect immutable rows and names without allocating or charging work.
    ///
    /// # Errors
    /// A fixed planning failure or the prepared owner's borrowed failure.
    #[allow(
        clippy::too_many_lines,
        reason = "complete named allocation ledger and borrowed name census"
    )]
    pub fn inspect<G>(
        prepared: &'a PreparedNetlist<'_, G>,
        job: &Job,
    ) -> Result<Self, InputPlanError<'a>> {
        inspect_check(job, "input.plan.entry")?;
        let (d, flat) = prepared.input_parts().map_err(InputPlanError::Source)?;
        let libs = d.libs.as_deref().ok_or(InputPlanError::MissingLibrary)?;
        let source = SourceView { d, flat };
        let packed = PackedBuildPlan::inspect(libs, job)?;
        let counts = Counts {
            pins: add(flat.pin_base as usize, flat.ports.len())?,
            nets: flat.net_root.len(),
            cells: flat.cell_inst.len(),
            masters: libs.cell_count() as usize,
        };
        let pins = fresh_vec_layout::<SrcPinRec>(counts.pins)?.size();
        let nets = fresh_vec_layout::<SrcNet>(counts.nets)?.size();
        let cells = fresh_vec_layout::<SrcCell>(counts.cells)?.size();
        let sinks = fresh_vec_layout::<SrcPin>(counts.pins)?.size();
        let sink_counts = fresh_vec_layout::<usize>(counts.nets)?.size();
        let weak = fresh_vec_layout::<(usize, SrcPin)>(counts.pins)?.size();
        let second = fresh_vec_layout::<Option<SrcPin>>(counts.nets)?.size();
        let drivers = fresh_vec_layout::<u32>(counts.nets)?.size();
        let touched = fresh_vec_layout::<usize>(counts.pins)?.size();
        let master_maps = fresh_hash_map_layout::<LibCellId, PinMap<'_>>(counts.masters)?.size();
        let mut pin_maps = 0;
        let mut master_name = 0;
        for loaded in &libs.libs {
            inspect_check(job, "input.plan.library")?;
            for master in &loaded.library.masters {
                inspect_check(job, "input.plan.master")?;
                pin_maps = add(
                    pin_maps,
                    fresh_hash_map_layout::<&str, (u16, PinDirection)>(master.pins.len())?.size(),
                )?;
                master_name = master_name.max(master.name.len());
            }
        }
        let mut pin_name = 0;
        let mut bad_pin_name = 0;
        for p in 0..flat.pin_base {
            inspect_check(job, "input.plan.pin")?;
            if source.leaf_pin(p).is_some() {
                let n = length(format_args!("{}", source.pin(SrcPin(p))))?;
                pin_name = pin_name.max(n);
                bad_pin_name = bad_pin_name.max(n);
            }
        }
        for &p in &flat.ports {
            inspect_check(job, "input.plan.port")?;
            pin_name = pin_name.max(length(format_args!(
                "{}",
                source.pin(SrcPin(flat.pin_base + p))
            ))?);
        }
        let mut net_name = 0;
        for &n in &flat.net_name {
            inspect_check(job, "input.plan.net")?;
            net_name = net_name.max(length(format_args!("{}", source.net(n)))?);
        }
        let pin_error = add(
            add(
                length(format_args!(
                    "{}",
                    PinMessage {
                        pin: "",
                        why: "is an internal pin",
                        master: ""
                    }
                ))?,
                bad_pin_name,
            )?,
            master_name,
        )?;
        let driver_error = add(
            add(
                length(format_args!(
                    "{}",
                    DriverMessage {
                        net: "",
                        a: "",
                        b: "",
                        count: u32::MAX
                    }
                ))?,
                net_name,
            )?,
            pin_name.checked_mul(2).ok_or(InputPlanError::Overflow)?,
        )?;
        let error_text = pin_error
            .max(driver_error)
            .max(DRIVER_INVARIANT.len())
            .max(CANCELLED.len())
            .max(BUDGET.len());
        fresh_vec_layout::<u8>(error_text)?;
        let input_peak = [
            pins,
            nets,
            cells,
            sinks,
            sink_counts,
            weak,
            second,
            drivers,
            touched,
            master_maps,
            pin_maps,
            error_text,
        ]
        .into_iter()
        .try_fold(0, add)?;
        let packed_bounds = packed.bounds();
        let peak = add(input_peak, packed_bounds.peak)?;
        let retained = add(
            [pins, nets, cells, sinks, error_text]
                .into_iter()
                .try_fold(0, add)?,
            packed_bounds.retained,
        )?;
        inspect_check(job, "input.plan.done")?;
        Ok(Self {
            source,
            packed,
            bounds: InputBuildBounds {
                pins,
                nets,
                cells,
                sinks,
                sink_counts,
                weak,
                second,
                drivers,
                touched,
                master_maps,
                pin_maps,
                error_text,
                input_peak,
                packed: packed_bounds,
                peak,
                retained,
                counts,
            },
        })
    }
    /// Named bounds for this exact prepared-owner borrow.
    #[must_use]
    pub fn bounds(&self) -> InputBuildBounds {
        self.bounds
    }

    /// Admit the checked combined peak once, then pack before constructing input.
    /// The callback's own allocations are caller owned. Full peak credit stays
    /// live until both payloads, including failure text, have been destroyed.
    ///
    /// # Errors
    /// Pre-admission cancellation or the caller's unchanged refusal.
    pub fn materialize<G, E>(
        self,
        job: &Job,
        admit: impl FnOnce(usize) -> Result<G, E>,
    ) -> Result<AdmittedInput<'a, G>, InputAdmissionError<E>> {
        if job.is_cancelled() {
            return Err(InputAdmissionError::Cancelled);
        }
        let guard = admit(self.bounds.peak).map_err(InputAdmissionError::Refused)?;
        let allocation = Allocation {
            bounds: Some(self.bounds),
        };
        // This unit admission is private, and only reached under the full outer guard.
        let (packed, input) = match self
            .packed
            .materialize(job, |_| Ok::<_, std::convert::Infallible>(()))
        {
            Ok(packed) => {
                let input = if packed.outcome().is_ok() {
                    Some(input_walk(self.source, job, &allocation))
                } else {
                    None
                };
                (Some(packed), input)
            }
            Err(PackedAdmissionError::Cancelled) => (
                None,
                Some(Err(allocation.kernel_failure(JobChargeError::Cancelled))),
            ),
            Err(PackedAdmissionError::Refused(never)) => match never {},
        };
        let retained = packed.as_ref().map_or(0, AdmittedPacked::retained_bytes)
            + match &input {
                Some(Ok(input)) => input_retained(input),
                Some(Err(BuildFailure::Diagnostic(d))) => d.message.capacity(),
                _ => 0,
            };
        Ok(AdmittedInput {
            input,
            packed,
            guard,
            _source: self.source.flat,
            bounds: self.bounds,
            retained,
        })
    }
}

/// Opaque paired result. Input and packed payloads precede the outer guard in
/// field-drop order. No extraction, mutable borrow or source conversion exists.
///
/// ```compile_fail
/// use sc_timing::source::{build::SourceBuildPlan,input_build::InputBuildPlan};
/// let job = sc_kernel::Job::default();
/// let snap = sc_db::Db::new().snapshot();
/// let admitted;
/// { let prepared = SourceBuildPlan::inspect(&snap,&job).unwrap().materialize(&job, |_|Ok::<_,()>(())).unwrap();
///   admitted = InputBuildPlan::inspect(&prepared,&job).unwrap().materialize(&job, |_|Ok::<_,()>(())).unwrap(); }
/// let _ = admitted.outcome();
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{TimingSource,input_build::AdmittedInput};
/// fn source<T: TimingSource>(_: &T) {}
/// fn escape(input: &AdmittedInput<'_,()>) { source(input); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::input_build::AdmittedInput;
/// fn escape(input: AdmittedInput<'_,()>) { let _ = input.into_inner(); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{ObjectIndex,input_build::AdmittedInput};
/// fn objects<T: ObjectIndex>(_: &T) {}
/// fn escape(input: &AdmittedInput<'_,()>) { objects(input); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{Names,input_build::AdmittedInput};
/// fn names<T: Names>(_: &T) {}
/// fn escape(input: &AdmittedInput<'_,()>) { names(input); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::input_build::AdmittedInput;
/// fn clone<T: Clone>(_: &T) {}
/// fn escape(input: &AdmittedInput<'_,()>) { clone(input); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::input_build::AdmittedInput;
/// fn deref<T: std::ops::Deref>(_: &T) {}
/// fn escape(input: &AdmittedInput<'_,()>) { deref(input); }
/// ```
pub struct AdmittedInput<'a, G> {
    input: Option<Result<GraphInput, BuildFailure>>,
    packed: Option<AdmittedPacked<()>>,
    #[allow(
        dead_code,
        reason = "retains full outer admission until both payloads drop"
    )]
    guard: G,
    _source: &'a FlatNetlist,
    bounds: InputBuildBounds,
    retained: usize,
}
impl<G> AdmittedInput<'_, G> {
    /// Borrow the exact successful input while retaining the whole paired owner.
    pub(crate) fn graph_input(&self) -> Result<&GraphInput, InputFailureRef<'_>> {
        self.outcome()?;
        match &self.input {
            Some(Ok(input)) => Ok(input),
            _ => unreachable!("outcome checked the input"),
        }
    }
    /// Borrow status or failure without exposing a source or graph consumer.
    ///
    /// # Errors
    /// Packing has priority, followed by the source diagnostic or storage failure.
    pub fn outcome(&self) -> Result<(), InputFailureRef<'_>> {
        if let Some(packed) = &self.packed {
            packed.outcome().map_err(InputFailureRef::Packed)?;
        }
        match &self.input {
            Some(Ok(_)) => Ok(()),
            Some(Err(BuildFailure::Diagnostic(d))) => Err(InputFailureRef::Diagnostic(d)),
            Some(Err(BuildFailure::Storage(e))) => Err(InputFailureRef::Storage(*e)),
            None => Err(InputFailureRef::Storage(InputStorageError::Capacity(
                "outcome",
            ))),
        }
    }
    /// Original combined admission ledger.
    #[must_use]
    pub fn bounds(&self) -> InputBuildBounds {
        self.bounds
    }
    /// Actual successful and surviving-error backing capacities, for verification.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.retained
    }
}
fn input_retained(input: &GraphInput) -> usize {
    input.pins.capacity() * size_of::<SrcPinRec>()
        + input.nets.capacity() * size_of::<SrcNet>()
        + input.cells.capacity() * size_of::<SrcCell>()
        + input
            .nets
            .iter()
            .map(|n| n.sinks.capacity() * size_of::<SrcPin>())
            .sum::<usize>()
}

#[derive(Clone, Copy)]
pub(super) struct SourceView<'a> {
    pub d: &'a Design,
    pub flat: &'a FlatNetlist,
}
impl<'a> SourceView<'a> {
    fn leaf_pin(self, p: u32) -> Option<u32> {
        if !*self.d.pins.alive.get(p) {
            return None;
        }
        let c = self.flat.inst_cell[self.d.pins.inst.get(p).index()];
        (c != NONE).then_some(c)
    }
    fn master_of(self, inst: u32) -> Option<(LibCellId, &'a Master)> {
        let MasterRef::LibCell(id) = *self.d.insts.master.get(inst) else {
            return None;
        };
        Some((id, self.d.libs.as_deref()?.master(id)))
    }
    /// The module of a block kept as a cell, for an instance that is one.
    fn block_of(self, inst: u32) -> Option<u32> {
        match *self.d.insts.master.get(inst) {
            MasterRef::Module(m) => Some(m.raw()),
            MasterRef::LibCell(_) => None,
        }
    }
    /// The ports of the blocks the cells of the source are instances of. A port counts once
    /// per name and bit (the first row), in row order, so the position is the same on every
    /// thread count.
    fn block_ports(self, a: &Allocation) -> Result<BlockPorts, BuildFailure> {
        let mut modules: Vec<u32> = self
            .flat
            .cell_inst
            .iter()
            .filter_map(|&i| self.block_of(i))
            .collect();
        modules.sort_unstable();
        modules.dedup();
        let mut table = BlockPorts::new();
        if modules.is_empty() {
            return Ok(table);
        }
        let mut next: HashMap<u32, u16> = HashMap::new();
        for p in 0..self.d.ports.len() {
            let id = PortId::new(p);
            let module = self.d.ports.module.get(p).raw();
            if !self.d.ports.is_alive(id) || modules.binary_search(&module).is_err() {
                continue;
            }
            let key = (
                module,
                self.d.ports.name.get(p).raw(),
                self.d.ports.bit_of(id).unwrap_or(i32::MIN),
            );
            if table.contains_key(&key) {
                continue;
            }
            let at = next.entry(module).or_insert(0);
            let dir = match *self.d.ports.dir.get(p) {
                PortDir::Input => PinDirection::Input,
                PortDir::Output => PinDirection::Output,
                PortDir::Inout => PinDirection::Inout,
            };
            if *at >= MAX_BLOCK_PORT_BITS {
                return Err(a.failure(
                    BLOCK_PORT_BITS,
                    format_args!(
                        "the block {} has more than {MAX_BLOCK_PORT_BITS} port bits",
                        self.d.names.get(self.d.modules.name.get(module).raw())
                    ),
                ));
            }
            table.insert(key, (*at, dir));
            *at += 1;
        }
        Ok(table)
    }
    /// The number of input pins of the block instances kept as cells.
    pub(super) fn block_input_pins(self) -> usize {
        let Ok(ports) = self.block_ports(&Allocation { bounds: None }) else {
            return 0;
        };
        self.flat
            .cell_inst
            .iter()
            .filter(|&&i| self.block_of(i).is_some())
            .flat_map(|&i| self.d.pins_of(InstId::new(i)))
            .filter(|p| {
                self.block_pin(&ports, p.raw())
                    .is_some_and(|(_, dir)| dir == PinDirection::Input)
            })
            .count()
    }
    /// The position and direction of the port that pin `p` of an instance of a block is on.
    fn block_pin(self, ports: &BlockPorts, p: u32) -> Option<(u16, PinDirection)> {
        let sub = self.block_of(self.d.pins.inst.get(p).raw())?;
        let bit = self
            .d
            .pins
            .bit_of(sc_core::id::PinId::new(p))
            .unwrap_or(i32::MIN);
        ports
            .get(&(sub, self.d.pins.port.get(p).raw(), bit))
            .copied()
    }
    /// The name of the module of a block instance.
    fn block_name(self, inst: u32) -> &'a str {
        match *self.d.insts.master.get(inst) {
            MasterRef::Module(m) => self.d.names.get(self.d.modules.name.get(m.raw()).raw()),
            MasterRef::LibCell(_) => "",
        }
    }
    fn flat_net(self, n: Option<NetId>) -> Option<usize> {
        let f = self.flat.flat_net[n?.index()];
        (f != NONE).then_some(f as usize)
    }
    fn pin(self, p: SrcPin) -> PinName<'a> {
        PinName {
            source: self,
            pin: p,
        }
    }
    fn net(self, n: u32) -> NetName<'a> {
        NetName {
            source: self,
            net: n,
        }
    }
}
struct PinName<'a> {
    source: SourceView<'a>,
    pin: SrcPin,
}
impl fmt::Display for PinName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let SourceView { d, flat } = self.source;
        if self.pin.0 >= flat.pin_base {
            let p = self.pin.0 - flat.pin_base;
            f.write_str(d.names.get(d.ports.name.get(p).raw()))?;
            if let Some(b) = d.ports.bit_of(PortId::new(p)) {
                write!(f, "[{b}]")?;
            }
        } else {
            let p = self.pin.0;
            let inst = d.pins.inst.get(p).raw();
            f.write_str(
                flat.prefix[d.insts.parent.get(inst).index()]
                    .as_deref()
                    .unwrap_or_default(),
            )?;
            let inst_name = d.inst_name(inst);
            let pin_name = d.names.get(d.pins.port.get(p).raw());
            for part in sc_core::hier_name::object_parts(&inst_name, pin_name) {
                f.write_str(part)?;
            }
        }
        Ok(())
    }
}
struct NetName<'a> {
    source: SourceView<'a>,
    net: u32,
}
impl fmt::Display for NetName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let SourceView { d, flat } = self.source;
        let n = self.net;
        f.write_str(
            flat.prefix[d.nets.parent.get(n).index()]
                .as_deref()
                .unwrap_or_default(),
        )?;
        f.write_str(&d.net_name(n))?;
        if let Some(b) = d.nets.bit_of(NetId::new(n)) {
            write!(f, "[{b}]")?;
        }
        Ok(())
    }
}
struct PinMessage<P, M> {
    pin: P,
    why: &'static str,
    master: M,
}
impl<P: fmt::Display, M: fmt::Display> fmt::Display for PinMessage<P, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pin `{}` {} of cell `{}`",
            self.pin, self.why, self.master
        )
    }
}
struct DriverMessage<N, A, B> {
    net: N,
    a: A,
    b: B,
    count: u32,
}
impl<N: fmt::Display, A: fmt::Display, B: fmt::Display> fmt::Display for DriverMessage<N, A, B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "net `{}` has more than one driver: `{}` and `{}`",
            self.net, self.a, self.b
        )?;
        if self.count > 2 {
            write!(f, " ({} drivers in all)", self.count)?;
        }
        Ok(())
    }
}

pub(super) enum BuildFailure {
    Diagnostic(Diagnostic),
    Storage(InputStorageError),
}
impl From<InputStorageError> for BuildFailure {
    fn from(e: InputStorageError) -> Self {
        Self::Storage(e)
    }
}
pub(super) struct Allocation {
    pub bounds: Option<InputBuildBounds>,
}
impl Allocation {
    fn check(&self, job: &Job, stage: &'static str) -> Result<(), BuildFailure> {
        #[cfg(test)]
        tests::cancel_at(stage);
        if self.bounds.is_none() {
            return crate::build::checkpoint(Some(job), stage).map_err(BuildFailure::Diagnostic);
        }
        if crate::build::cancelled_at(job, stage) {
            Err(self.kernel_failure(JobChargeError::Cancelled))
        } else {
            Ok(())
        }
    }
    fn kernel_failure(&self, e: JobChargeError) -> BuildFailure {
        let (id, text) = match e {
            JobChargeError::Cancelled => ("KRN0003", CANCELLED),
            JobChargeError::Budget => ("KRN0002", BUDGET),
        };
        let Some(code) = sc_kernel::CODES.iter().find(|c| c.code.as_str() == id) else {
            return InputStorageError::Capacity("kernel_code").into();
        };
        self.failure(code.code.clone(), format_args!("{text}"))
    }
    fn charge(&self, job: &Job, n: u64) -> Result<(), BuildFailure> {
        if self.bounds.is_none() {
            job.charge(n).map_err(BuildFailure::Diagnostic)
        } else {
            job.charge_checked(n).map_err(|e| self.kernel_failure(e))
        }
    }
    fn failure(&self, code: Code, args: fmt::Arguments<'_>) -> BuildFailure {
        let Some(bounds) = self.bounds else {
            return BuildFailure::Diagnostic(Diagnostic::new(code, args.to_string()));
        };
        let Ok(n) = formatted_len(args) else {
            return InputStorageError::Capacity("message").into();
        };
        if n > bounds.error_text {
            return InputStorageError::Capacity("message").into();
        }
        if let Err(e) = reserve_at("message") {
            return e.into();
        }
        let mut message = String::new();
        if message.try_reserve_exact(n).is_err() {
            return InputStorageError::Allocation("message").into();
        }
        if message.capacity() != n
            || (BoundedWriter {
                text: &mut message,
                limit: n,
            })
            .write_fmt(args)
            .is_err()
        {
            return InputStorageError::Capacity("message").into();
        }
        BuildFailure::Diagnostic(Diagnostic::new(code, message))
    }
    fn vector<T>(&self, n: usize, site: &'static str) -> Result<Vec<T>, BuildFailure> {
        if self.bounds.is_none() {
            return Ok(Vec::with_capacity(n));
        }
        self.room(0, n, self.limit(site), site)?;
        reserve_at(site)?;
        let mut v = Vec::new();
        v.try_reserve_exact(n)
            .map_err(|_| InputStorageError::Allocation(site))?;
        if v.capacity() != n {
            return Err(InputStorageError::Capacity(site).into());
        }
        Ok(v)
    }
    fn filled<T: Clone>(
        &self,
        n: usize,
        value: T,
        site: &'static str,
    ) -> Result<Vec<T>, BuildFailure> {
        let mut v = self.vector(n, site)?;
        for _ in 0..n {
            self.push(&mut v, value.clone(), site)?;
        }
        Ok(v)
    }
    fn limit(&self, site: &'static str) -> usize {
        self.bounds.map_or(usize::MAX, |b| match site {
            "nets" | "second" | "drivers" | "sink_counts" => b.counts.nets,
            "cells" => b.counts.cells,
            "master_maps" => b.counts.masters,
            "pins" | "weak" | "touched" | "sinks" => b.counts.pins,
            _ => 0,
        })
    }
    fn room(
        &self,
        len: usize,
        additional: usize,
        limit: usize,
        site: &'static str,
    ) -> Result<(), BuildFailure> {
        if self.bounds.is_some() && len.checked_add(additional).is_none_or(|n| n > limit) {
            Err(InputStorageError::Capacity(site).into())
        } else {
            Ok(())
        }
    }
    fn push<T>(&self, v: &mut Vec<T>, value: T, site: &'static str) -> Result<(), BuildFailure> {
        self.room(v.len(), 1, self.limit(site).min(v.capacity()), site)?;
        v.push(value);
        Ok(())
    }
    fn map<K: Eq + std::hash::Hash, V>(
        &self,
        map: &mut HashMap<K, V>,
        n: usize,
        site: &'static str,
    ) -> Result<(), BuildFailure> {
        if self.bounds.is_some() {
            reserve_at(site)?;
            map.try_reserve(n)
                .map_err(|_| InputStorageError::Allocation(site))?;
        }
        Ok(())
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "source attachment updates four parallel per-net arrays"
)]
fn attach(
    source: SourceView<'_>,
    a: &Allocation,
    nets: &mut [SrcNet],
    weak: &mut Vec<(usize, SrcPin)>,
    second: &mut [Option<SrcPin>],
    drivers: &mut [u32],
    net: Option<NetId>,
    pin: SrcPin,
    kind: PinKind,
) -> Result<(), BuildFailure> {
    let Some(f) = source.flat_net(net) else {
        return Ok(());
    };
    if kind.drives_if_alone() {
        a.push(weak, (f, pin), "weak")?;
    } else if kind.drives() {
        drivers[f] += 1;
        match nets[f].driver {
            None => nets[f].driver = Some(pin),
            Some(_) if second[f].is_none() => second[f] = Some(pin),
            Some(_) => {}
        }
    } else {
        a.push(&mut nets[f].sinks, pin, "sinks")?;
    }
    Ok(())
}

/// The original serial input passes, shared by legacy and admitted construction.
#[allow(
    clippy::too_many_lines,
    reason = "preserves ordered input passes and exact work-charge boundaries"
)]
pub(super) fn input_walk(
    source: SourceView<'_>,
    job: &Job,
    a: &Allocation,
) -> Result<GraphInput, BuildFailure> {
    let SourceView { d, flat } = source;
    a.check(job, "source.input.nets.before")?;
    let mut nets = a.vector(flat.net_root.len(), "nets")?;
    for &r in &flat.net_name {
        a.push(
            &mut nets,
            SrcNet {
                name_id: r,
                driver: None,
                sinks: Vec::new(),
                constant: None,
            },
            "nets",
        )?;
    }
    a.check(job, "source.input.nets.after")?;
    // This capacity prepass ignores directions and errors. It changes no work charge.
    if a.bounds.is_some() {
        let mut counts = a.filled(nets.len(), 0usize, "sink_counts")?;
        for p in 0..flat.pin_base {
            a.check(job, "source.input.capacity.pin")?;
            if source.leaf_pin(p).is_some()
                && let Some(f) = source.flat_net(*d.pins.net.get(p))
            {
                counts[f] = counts[f]
                    .checked_add(1)
                    .ok_or(InputStorageError::Capacity("sinks"))?;
            }
        }
        for &p in &flat.ports {
            a.check(job, "source.input.capacity.port")?;
            if let Some(f) = source.flat_net(d.ports.net_of(PortId::new(p))) {
                counts[f] = counts[f]
                    .checked_add(1)
                    .ok_or(InputStorageError::Capacity("sinks"))?;
            }
        }
        let mut total = 0usize;
        for (net, count) in nets.iter_mut().zip(counts) {
            a.check(job, "source.input.capacity.sink")?;
            total = total
                .checked_add(count)
                .ok_or(InputStorageError::Capacity("sinks"))?;
            a.room(0, total, a.limit("sinks"), "sinks")?;
            net.sinks = a.vector(count, "sinks")?;
        }
    }
    for n in 0..d.nets.len() {
        a.check(job, "source.input.net")?;
        let f = flat.flat_net[n as usize];
        if f != NONE
            && nets[f as usize].constant.is_none()
            && let Some(v) = d.nets.constant_of(NetId::new(n))
        {
            nets[f as usize].constant = Some(v);
        }
    }
    let q = a.bounds.map_or(0, |b| b.counts.pins);
    let mut weak = a.vector(q, "weak")?;
    let mut second = a.filled(nets.len(), None, "second")?;
    let mut drivers = a.filled(nets.len(), 0u32, "drivers")?;
    let mut pins = a.vector(q, "pins")?;
    let block_ports = source.block_ports(a)?;
    let mut by_name = MasterMap::new();
    a.map(
        &mut by_name,
        a.bounds.map_or(0, |b| b.counts.masters),
        "master_maps",
    )?;
    for p in 0..flat.pin_base {
        a.check(job, "source.input.pin")?;
        let Some(cell) = source.leaf_pin(p) else {
            continue;
        };
        let inst = flat.cell_inst[cell as usize];
        let Some((cid, master)) = source.master_of(inst) else {
            // An instance of a block kept as a cell: the pin is on a port of the block.
            let Some((lib_pin, dir)) = source.block_pin(&block_ports, p) else {
                return Err(a.failure(
                    BLOCK_PIN_NOT_PORT,
                    format_args!(
                        "{}",
                        PinMessage {
                            pin: source.pin(SrcPin(p)),
                            why: "is not a port",
                            master: source.block_name(inst)
                        }
                    ),
                ));
            };
            let kind = match dir {
                PinDirection::Output => PinKind::CellOut,
                PinDirection::Inout => PinKind::CellInOut,
                PinDirection::Input | PinDirection::Internal => PinKind::CellIn,
            };
            let id = SrcPin(p);
            a.push(
                &mut pins,
                SrcPinRec {
                    id,
                    kind,
                    cell: Some(cell),
                    lib_pin: Some(lib_pin),
                },
                "pins",
            )?;
            attach(
                source,
                a,
                &mut nets,
                &mut weak,
                &mut second,
                &mut drivers,
                *d.pins.net.get(p),
                id,
                kind,
            )?;
            continue;
        };
        if !by_name.contains_key(&cid) {
            a.room(
                by_name.len(),
                1,
                a.limit("master_maps").min(by_name.capacity()),
                "master_maps",
            )?;
            let mut table = PinMap::new();
            a.map(&mut table, master.pins.len(), "pin_maps")?;
            for (i, mp) in master.pins.iter().enumerate() {
                a.check(job, "source.input.library_pin")?;
                if let Ok(i) = u16::try_from(i)
                    && !table.contains_key(mp.name.as_str())
                {
                    a.room(
                        table.len(),
                        1,
                        master.pins.len().min(table.capacity()),
                        "pin_maps",
                    )?;
                    table.insert(mp.name.as_str(), (i, mp.direction));
                }
            }
            by_name.insert(cid, table);
        }
        let table = &by_name[&cid];
        a.check(job, "source.input.lookup")?;
        let port = d.names.get(d.pins.port.get(p).raw());
        let bad = |why| {
            a.failure(
                PIN_NOT_IN_CELL,
                format_args!(
                    "{}",
                    PinMessage {
                        pin: source.pin(SrcPin(p)),
                        why,
                        master: master.name.as_str()
                    }
                ),
            )
        };
        let &(lib_pin, dir) = table
            .get(port.as_ref())
            .ok_or_else(|| bad("is not a pin"))?;
        let kind = match dir {
            PinDirection::Input => PinKind::CellIn,
            PinDirection::Output => PinKind::CellOut,
            PinDirection::Inout => PinKind::CellInOut,
            PinDirection::Internal => return Err(bad("is an internal pin")),
        };
        let id = SrcPin(p);
        a.push(
            &mut pins,
            SrcPinRec {
                id,
                kind,
                cell: Some(cell),
                lib_pin: Some(lib_pin),
            },
            "pins",
        )?;
        attach(
            source,
            a,
            &mut nets,
            &mut weak,
            &mut second,
            &mut drivers,
            *d.pins.net.get(p),
            id,
            kind,
        )?;
    }
    a.charge(job, u64::from(flat.pin_base))?;
    // The weak pins of cells come first in `weak`; those of ports follow (`weak_ports`).
    let weak_ports = weak.len();
    for &p in &flat.ports {
        a.check(job, "source.input.port")?;
        let kind = match *d.ports.dir.get(p) {
            PortDir::Input => PinKind::InPort,
            PortDir::Inout => PinKind::InOutPort,
            PortDir::Output => PinKind::OutPort,
        };
        let id = SrcPin(flat.pin_base + p);
        a.push(
            &mut pins,
            SrcPinRec {
                id,
                kind,
                cell: None,
                lib_pin: None,
            },
            "pins",
        )?;
        attach(
            source,
            a,
            &mut nets,
            &mut weak,
            &mut second,
            &mut drivers,
            d.ports.net_of(PortId::new(p)),
            id,
            kind,
        )?;
    }
    let mut touched = a.vector(q, "touched")?;
    // A bidirectional port drives its net before a bidirectional pin of a cell does: a pad is
    // reached from the port. Else the lowest pin drives.
    let (cells_weak, ports_weak) = weak.split_at(weak_ports);
    for &(f, pin) in ports_weak.iter().chain(cells_weak) {
        a.check(job, "source.input.weak")?;
        if nets[f].driver.is_none() {
            nets[f].driver = Some(pin);
        } else {
            a.push(&mut nets[f].sinks, pin, "sinks")?;
            a.push(&mut touched, f, "touched")?;
        }
    }
    for f in touched {
        a.check(job, "source.input.sort.before")?;
        nets[f].sinks.sort_unstable();
        a.check(job, "source.input.sort.after")?;
    }
    let mut multiple = None;
    for (n, &count) in drivers.iter().enumerate() {
        a.check(job, "source.input.driver")?;
        if count > 1 {
            multiple = Some(n);
            break;
        }
    }
    if let Some(n) = multiple {
        let (Some(first), Some(second)) = (nets[n].driver, second[n]) else {
            return Err(a.failure(INVARIANT, format_args!("{DRIVER_INVARIANT}")));
        };
        return Err(a.failure(
            MULTI_DRIVER,
            format_args!(
                "{}",
                DriverMessage {
                    net: source.net(nets[n].name_id),
                    a: source.pin(first),
                    b: source.pin(second),
                    count: drivers[n]
                }
            ),
        ));
    }
    let mut cells = a.vector(flat.cell_inst.len(), "cells")?;
    for &i in &flat.cell_inst {
        a.check(job, "source.input.cell")?;
        let model = match *d.insts.master.get(i) {
            MasterRef::LibCell(c) => CellModel::Lib(c),
            MasterRef::Module(_) => CellModel::Arcs(Vec::new()),
        };
        a.push(&mut cells, SrcCell { model }, "cells")?;
    }
    a.charge(job, nets.len() as u64)?;
    Ok(GraphInput { pins, nets, cells })
}
/// The graph input of the source in parallel, equal to [`input_walk`] (the same pins, nets,
/// cells, errors and charges): the walk of the admitted path keeps its exact reservations, this
/// one makes its tables a row at a time. The records of the pins and ports in ID order; then
/// the attached records grouped by net (`csr_from_pairs`, ascending within a net), and each net
/// made from its row. A strong driver is the first in ID order and a weak pin drives only when
/// the net has no strong driver and it is the first weak port, else the first weak pin; every other pin is a sink, so the
/// sinks stay ascending. Serial: the constants, one step per constant net. Memory: the input
/// plus 12 bytes per pin for the grouping, at any thread count.
#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "one pass per table; a row of a design table fits u32"
)]
pub(super) fn parallel_input(
    source: SourceView<'_>,
    job: &Job,
) -> Result<GraphInput, BuildFailure> {
    use sc_kernel::{compact, csr_from_pairs, map_range};
    let SourceView { d, flat } = source;
    let a = Allocation { bounds: None };
    a.check(job, "source.input.nets.before")?;
    // The constant of a flat net is that of its first raw net with one.
    let mut constants: Vec<Option<bool>> = Vec::new();
    let with_constant = compact(d.nets.len() as usize, |n| {
        flat.flat_net[n] != NONE && d.nets.constant_of(NetId::new(n as u32)).is_some()
    });
    if !with_constant.is_empty() {
        constants = vec![None; flat.net_root.len()];
        for &n in &with_constant {
            let f = flat.flat_net[n as usize] as usize;
            if constants[f].is_none() {
                constants[f] = d.nets.constant_of(NetId::new(n));
            }
        }
    }
    a.check(job, "source.input.tables")?;
    // The pins of each library cell by name; the first of two equal names stays.
    let cell_count = d.libs.as_deref().map_or(0, |l| l.cell_count() as usize);
    let tables: Vec<PinMap<'_>> = map_range(cell_count, |id| {
        let mut table = PinMap::new();
        let Some(libs) = d.libs.as_deref() else {
            return table;
        };
        let master = libs.master(LibCellId::new(id as u32));
        for (i, mp) in master.pins.iter().enumerate() {
            if let Ok(i) = u16::try_from(i) {
                table.entry(mp.name.as_str()).or_insert((i, mp.direction));
            }
        }
        table
    });
    // The pin rows that are pins of the source, in ID order.
    let block_ports = source.block_ports(&a)?;
    let rows = compact(flat.pin_base as usize, |p| {
        source.leaf_pin(p as u32).is_some()
    });
    a.check(job, "source.input.pins")?;
    let looked_up = |p: u32| -> (Option<(u16, PinDirection)>, u32, u32) {
        let cell = source.leaf_pin(p).unwrap_or(NONE);
        let inst = flat.cell_inst[cell as usize];
        let Some((id, _)) = source.master_of(inst) else {
            return (source.block_pin(&block_ports, p), cell, inst);
        };
        let port = d.names.get(d.pins.port.get(p).raw());
        (
            tables[id.raw() as usize].get(port.as_ref()).copied(),
            cell,
            inst,
        )
    };
    // The first pin in ID order that its cell does not have.
    if let Some(&k) = compact(
        rows.len(),
        |k| !matches!(looked_up(rows[k]).0, Some((_, dir)) if dir != PinDirection::Internal),
    )
    .first()
    {
        let p = rows[k as usize];
        let (found, _, inst) = looked_up(p);
        if source.block_of(inst).is_some() {
            return Err(a.failure(
                BLOCK_PIN_NOT_PORT,
                format_args!(
                    "{}",
                    PinMessage {
                        pin: source.pin(SrcPin(p)),
                        why: "is not a port",
                        master: source.block_name(inst),
                    }
                ),
            ));
        }
        let master = source.master_of(inst).map_or("", |(_, m)| m.name.as_str());
        let why = if found.is_none() {
            "is not a pin"
        } else {
            "is an internal pin"
        };
        return Err(a.failure(
            PIN_NOT_IN_CELL,
            format_args!(
                "{}",
                PinMessage {
                    pin: source.pin(SrcPin(p)),
                    why,
                    master,
                }
            ),
        ));
    }
    a.charge(job, u64::from(flat.pin_base))?;
    let port_kind = |p: u32| match *d.ports.dir.get(p) {
        PortDir::Input => PinKind::InPort,
        PortDir::Inout => PinKind::InOutPort,
        PortDir::Output => PinKind::OutPort,
    };
    let records = rows.len() + flat.ports.len();
    let pins: Vec<SrcPinRec> = map_range(records, |i| {
        if let Some(&p) = rows.get(i) {
            let (found, cell, _) = looked_up(p);
            let (lib_pin, dir) = found.unwrap_or((0, PinDirection::Input));
            SrcPinRec {
                id: SrcPin(p),
                kind: match dir {
                    PinDirection::Output => PinKind::CellOut,
                    PinDirection::Inout => PinKind::CellInOut,
                    PinDirection::Input | PinDirection::Internal => PinKind::CellIn,
                },
                cell: Some(cell),
                lib_pin: Some(lib_pin),
            }
        } else {
            let p = flat.ports[i - rows.len()];
            SrcPinRec {
                id: SrcPin(flat.pin_base + p),
                kind: port_kind(p),
                cell: None,
                lib_pin: None,
            }
        }
    });
    // The records attached to a net, grouped by net in record order.
    let net_of = |i: usize| -> Option<usize> {
        match rows.get(i) {
            Some(&p) => source.flat_net(*d.pins.net.get(p)),
            None => source.flat_net(d.ports.net_of(PortId::new(flat.ports[i - rows.len()]))),
        }
    };
    let attached = compact(records, |i| net_of(i).is_some());
    let pairs = map_range(attached.len(), |k| {
        let i = attached[k];
        (net_of(i as usize).unwrap_or(0) as u32, i)
    });
    a.check(job, "source.input.group")?;
    let groups = csr_from_pairs(flat.net_root.len(), &pairs).map_err(BuildFailure::Diagnostic)?;
    drop(pairs);
    a.check(job, "source.input.nets")?;
    // The strong drivers of a net: their number, and the first two.
    let strong = |f: usize| {
        let mut it = groups
            .row(f)
            .iter()
            .map(|&i| &pins[i as usize])
            .filter(|r| r.kind.drives());
        let (first, second) = (it.next().map(|r| r.id), it.next().map(|r| r.id));
        (
            first,
            second,
            it.count() + usize::from(first.is_some()) + usize::from(second.is_some()),
        )
    };
    if let Some(&n) = compact(flat.net_root.len(), |f| strong(f).2 > 1).first() {
        let n = n as usize;
        let (first, second, count) = strong(n);
        let (Some(first), Some(second)) = (first, second) else {
            return Err(a.failure(INVARIANT, format_args!("{DRIVER_INVARIANT}")));
        };
        return Err(a.failure(
            MULTI_DRIVER,
            format_args!(
                "{}",
                DriverMessage {
                    net: source.net(flat.net_name[n]),
                    a: source.pin(first),
                    b: source.pin(second),
                    count: u32::try_from(count).unwrap_or(u32::MAX),
                }
            ),
        ));
    }
    let nets: Vec<SrcNet> = map_range(flat.net_root.len(), |f| {
        let row = groups.row(f);
        let is_weak = |r: &SrcPinRec| r.kind.drives_if_alone();
        let is_strong = |r: &SrcPinRec| !r.kind.drives_if_alone() && r.kind.drives();
        let strong_driver = row
            .iter()
            .map(|&i| &pins[i as usize])
            .find(|r| is_strong(r))
            .map(|r| r.id);
        let weak_driver = strong_driver.is_none().then(|| {
            // A bidirectional port first, else the lowest bidirectional pin.
            row.iter()
                .map(|&i| &pins[i as usize])
                .filter(|r| is_weak(r))
                .min_by_key(|r| (r.kind != PinKind::InOutPort, r.id))
                .map(|r| r.id)
        });
        let driver = strong_driver.or(weak_driver.flatten());
        let sinks: Vec<SrcPin> = row
            .iter()
            .map(|&i| &pins[i as usize])
            .filter(|r| !is_strong(r) && Some(r.id) != driver)
            .map(|r| r.id)
            .collect();
        SrcNet {
            name_id: flat.net_name[f],
            driver,
            sinks,
            constant: constants.get(f).copied().flatten(),
        }
    });
    a.check(job, "source.input.cells")?;
    let cells: Vec<SrcCell> = map_range(flat.cell_inst.len(), |c| SrcCell {
        model: match *d.insts.master.get(flat.cell_inst[c]) {
            MasterRef::LibCell(id) => CellModel::Lib(id),
            MasterRef::Module(_) => CellModel::Arcs(Vec::new()),
        },
    });
    a.charge(job, nets.len() as u64)?;
    Ok(GraphInput { pins, nets, cells })
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "deterministic test-only fallible reservation injection"
)]
fn reserve_at(site: &'static str) -> Result<(), InputStorageError> {
    #[cfg(test)]
    if tests::fail_reserve(site) {
        return Err(InputStorageError::Allocation(site));
    }
    let _ = site;
    Ok(())
}

#[cfg(test)]
mod tests;
