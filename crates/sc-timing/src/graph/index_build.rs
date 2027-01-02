//! Source IDs, sparse positions and cell pairs under a retained admission.
//!
//! This boundary ends before CSR construction. It exposes no graph or source.
use std::fmt::{self, Write};
use std::mem::size_of;

use craft_api::diag::{Code, Diagnostic};
use craft_db::accounting::{AccountingError, fresh_vec_layout};
use craft_kernel::Job;

use super::NONE;
use crate::codes::INVARIANT;
use crate::source::build::{BoundedWriter, formatted_len};
use crate::source::input_build::{AdmittedInput, InputFailureRef};
use crate::source::{GraphInput, SrcPin};

const CANCELLED: &str = "job cancelled";
const PIN_RANGE: &str = "pins do not fit 32 bits";
type CellPair = (u32, (u16, u32));

/// Fixed planning failure, or an unchanged borrowed paired-input failure.
#[derive(Clone, Copy, Debug)]
pub enum GraphIndexPlanError<'a> {
    /// Cancellation during allocation-free inspection.
    Cancelled,
    /// Count or requested-layout arithmetic overflow.
    Overflow,
    /// The compiler or target has no audited allocation model.
    UnsupportedLayout,
    /// The existing paired failure, without cloning its text.
    Input(InputFailureRef<'a>),
}
impl From<AccountingError> for GraphIndexPlanError<'_> {
    fn from(e: AccountingError) -> Self {
        match e {
            AccountingError::UnsupportedLayout => Self::UnsupportedLayout,
            AccountingError::Overflow => Self::Overflow,
        }
    }
}

/// Refusal before any owned prefix allocation.
#[derive(Debug, PartialEq, Eq)]
pub enum GraphIndexAdmissionError<E> {
    /// Cancellation before calling admission.
    Cancelled,
    /// The unchanged callback refusal.
    Refused(E),
}
/// Fixed storage failure, requiring no diagnostic allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphIndexStorageError {
    /// A named fallible reservation failed.
    Allocation(&'static str),
    /// A write or message exceeded its inspected or reserved extent.
    Capacity(&'static str),
}
/// A construction failure retained behind the prefix guard.
#[derive(Clone, Copy, Debug)]
pub enum GraphIndexFailureRef<'a> {
    /// The complete legacy semantic or kernel diagnostic.
    Diagnostic(&'a Diagnostic),
    /// Fixed storage failure.
    Storage(GraphIndexStorageError),
}
/// Simultaneous fresh requested layouts for the exact paired input, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphIndexBounds {
    /// One source ID per input pin.
    pub source_ids: usize,
    /// Sparse source-ID-to-position backing, including holes.
    pub positions: usize,
    /// One pair for each pin having both cell and library-pin membership.
    pub cell_pairs: usize,
    /// Largest complete semantic or cancellation diagnostic.
    pub error_text: usize,
    /// Checked sum of all four fields, including late error overlap.
    pub peak: usize,
    /// Upper bound for successful backing or a surviving failure message.
    pub retained: usize,
    counts: Counts,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counts {
    pins: usize,
    positions: usize,
    pairs: usize,
}

/// An allocation-free plan bound to one admitted paired owner and its credit.
/// Semantic errors are raised only during construction in their original order.
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::GraphIndexPlan, source::input_build::AdmittedInput};
/// fn escape<'a>(input: &AdmittedInput<'_, ()>, job: &craft_kernel::Job) -> GraphIndexPlan<'a> {
///     GraphIndexPlan::inspect(input, job).unwrap()
/// }
/// ```
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::GraphIndexPlan, source::{GraphInput,input_build::AdmittedInput}};
/// fn inject(input: &AdmittedInput<'_, ()>, other: &GraphInput, lib: &sc_timing::delay::PackedLib, job: &craft_kernel::Job) {
///     let _ = GraphIndexPlan::inspect(input, other, lib, job);
/// }
/// ```
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::GraphIndexPlan, source::input_build::AdmittedInput};
/// fn release(input: AdmittedInput<'_, ()>, job: &craft_kernel::Job) {
///     let plan = GraphIndexPlan::inspect(&input, job).unwrap();
///     drop(input);
///     let _ = plan.materialize(job, |_| Ok::<_, ()>(()));
/// }
/// ```
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::GraphIndexPlan,source::input_build::AdmittedInput};
/// fn replace<'a>(input: &mut AdmittedInput<'a, ()>, other: AdmittedInput<'a, ()>, job: &craft_kernel::Job) {
///     let plan = GraphIndexPlan::inspect(input, job).unwrap();
///     *input = other;
///     let _ = plan.materialize(job, |_| Ok::<_, ()>(()));
/// }
/// ```
pub struct GraphIndexPlan<'a> {
    input: &'a GraphInput,
    bounds: GraphIndexBounds,
}
fn add(a: usize, b: usize) -> Result<usize, GraphIndexPlanError<'static>> {
    a.checked_add(b).ok_or(GraphIndexPlanError::Overflow)
}
fn length(args: fmt::Arguments<'_>) -> Result<usize, GraphIndexPlanError<'static>> {
    formatted_len(args).map_err(|_| GraphIndexPlanError::Overflow)
}
fn inspect_check(job: &Job, stage: &'static str) -> Result<(), GraphIndexPlanError<'static>> {
    if crate::build::cancelled_at(job, stage) {
        Err(GraphIndexPlanError::Cancelled)
    } else {
        Ok(())
    }
}
impl<'a> GraphIndexPlan<'a> {
    /// Inspect the exact successful paired input without allocation or work charges.
    ///
    /// # Errors
    /// Fixed cancellation/layout failure, or the paired owner's borrowed failure.
    pub fn inspect<G>(
        admitted: &'a AdmittedInput<'_, G>,
        job: &Job,
    ) -> Result<Self, GraphIndexPlanError<'a>> {
        inspect_check(job, "graph.index.plan.entry")?;
        let input = admitted.graph_input().map_err(GraphIndexPlanError::Input)?;
        Self::inspect_input(input, job)
    }
    fn inspect_input(input: &'a GraphInput, job: &Job) -> Result<Self, GraphIndexPlanError<'a>> {
        let mut error_text = CANCELLED.len().max(PIN_RANGE.len());
        for w in input.pins.windows(2) {
            inspect_check(job, "graph.index.plan.order")?;
            error_text =
                error_text.max(length(format_args!("{}", OrderMessage(w[0].id, w[1].id)))?);
        }
        let mut pairs = 0;
        for p in &input.pins {
            inspect_check(job, "graph.index.plan.pin")?;
            if let (Some(c), Some(_)) = (p.cell, p.lib_pin) {
                pairs = add(pairs, 1)?;
                error_text = error_text.max(length(format_args!("{}", CellMessage(p.id, c)))?);
            }
        }
        let counts = Counts {
            pins: input.pins.len(),
            positions: input
                .pins
                .last()
                .map_or(Ok(0), |p| add(p.id.0 as usize, 1))?,
            pairs,
        };
        let source_ids = fresh_vec_layout::<SrcPin>(counts.pins)?.size();
        let positions = fresh_vec_layout::<u32>(counts.positions)?.size();
        let cell_pairs = fresh_vec_layout::<CellPair>(counts.pairs)?.size();
        let arrays = add(add(source_ids, positions)?, cell_pairs)?;
        let peak = add(arrays, error_text)?;
        inspect_check(job, "graph.index.plan.done")?;
        Ok(Self {
            input,
            bounds: GraphIndexBounds {
                source_ids,
                positions,
                cell_pairs,
                error_text,
                peak,
                retained: arrays.max(error_text),
                counts,
            },
        })
    }
    /// Named requested layouts for this paired-owner borrow.
    #[must_use]
    pub fn bounds(&self) -> GraphIndexBounds {
        self.bounds
    }
    /// Admit the whole peak once before constructing the shared graph prefix.
    /// Callback allocations are caller owned. Full credit stays until payload drop.
    ///
    /// # Errors
    /// Pre-admission cancellation or unchanged caller refusal.
    pub fn materialize<G, E>(
        self,
        job: &Job,
        admit: impl FnOnce(usize) -> Result<G, E>,
    ) -> Result<PreparedGraphIndex<'a, G>, GraphIndexAdmissionError<E>> {
        if job.is_cancelled() {
            return Err(GraphIndexAdmissionError::Cancelled);
        }
        let guard = admit(self.bounds.peak).map_err(GraphIndexAdmissionError::Refused)?;
        let outcome = build_index(
            self.input,
            job,
            &Allocation {
                bounds: Some(self.bounds),
            },
        );
        let retained = match &outcome {
            Ok(index) => index.retained_bytes(),
            Err(BuildFailure::Diagnostic(d)) => d.message.capacity(),
            Err(BuildFailure::Storage(_)) => 0,
        };
        Ok(PreparedGraphIndex {
            outcome,
            guard,
            _input: self.input,
            bounds: self.bounds,
            retained,
        })
    }
}

/// Opaque prefix payload. Its arrays or failure text drop before the guard.
/// No extraction, mutation, cloning, graph continuation or source traits exist.
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::{GraphIndexPlan,PreparedGraphIndex}, source::input_build::AdmittedInput};
/// fn escape<'a>(input: &AdmittedInput<'_, ()>, job: &craft_kernel::Job) -> PreparedGraphIndex<'a, ()> {
///     GraphIndexPlan::inspect(input, job).unwrap().materialize(job, |_| Ok::<_, ()>(())).unwrap()
/// }
/// ```
///
/// ```compile_fail
/// use sc_timing::graph::index_build::PreparedGraphIndex;
/// fn extract(owner: PreparedGraphIndex<'_, ()>) { let _ = owner.into_inner(); }
/// ```
///
/// ```compile_fail
/// use sc_timing::graph::index_build::PreparedGraphIndex;
/// fn cloneable<T: Clone>(_: &T) {}
/// fn clone(owner: &PreparedGraphIndex<'_, ()>) { cloneable(owner); }
/// ```
///
/// ```compile_fail
/// use sc_timing::graph::{Graph,index_build::PreparedGraphIndex};
/// fn graph(owner: PreparedGraphIndex<'_, ()>) { let _: Graph = owner.into(); }
/// ```
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::PreparedGraphIndex,source::TimingSource};
/// fn consumer<T: TimingSource>(_: &T) {}
/// fn source(owner: &PreparedGraphIndex<'_, ()>) { consumer(owner); }
/// ```
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::PreparedGraphIndex,source::Names};
/// fn consumer<T: Names>(_: &T) {}
/// fn names(owner: &PreparedGraphIndex<'_, ()>) { consumer(owner); }
/// ```
///
/// ```compile_fail
/// use sc_timing::graph::index_build::PreparedGraphIndex;
/// fn deref<T: std::ops::Deref>(_: &T) {}
/// fn escape(owner: &PreparedGraphIndex<'_, ()>) { deref(owner); }
/// ```
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::GraphIndexPlan, source::{build::SourceBuildPlan,input_build::InputBuildPlan}};
/// fn mutate(snap: &mut craft_db::Snapshot, job: &craft_kernel::Job) {
///     let source = SourceBuildPlan::inspect(snap,job).unwrap().materialize(job, |_|Ok::<_,()>(())).unwrap();
///     let pair = InputBuildPlan::inspect(&source,job).unwrap().materialize(job, |_|Ok::<_,()>(())).unwrap();
///     let owner = GraphIndexPlan::inspect(&pair,job).unwrap().materialize(job, |_|Ok::<_,()>(())).unwrap();
///     snap.design.libs = None;
///     let _ = owner.outcome();
/// }
/// ```
///
/// ```compile_fail
/// use sc_timing::{graph::index_build::GraphIndexPlan,source::input_build::AdmittedInput};
/// fn release(input: AdmittedInput<'_, ()>, job: &craft_kernel::Job) {
///     let owner = GraphIndexPlan::inspect(&input,job).unwrap().materialize(job, |_|Ok::<_,()>(())).unwrap();
///     drop(input);
///     let _ = owner.outcome();
/// }
/// ```
pub struct PreparedGraphIndex<'a, G> {
    outcome: Result<GraphIndex, BuildFailure>,
    #[allow(
        dead_code,
        reason = "retains full prefix credit until payload destruction"
    )]
    guard: G,
    _input: &'a GraphInput,
    bounds: GraphIndexBounds,
    retained: usize,
}
impl<G> PreparedGraphIndex<'_, G> {
    /// Borrow the success status or owned failure behind the guard.
    ///
    /// # Errors
    /// The first legacy prefix diagnostic or a fixed storage failure.
    pub fn outcome(&self) -> Result<(), GraphIndexFailureRef<'_>> {
        match &self.outcome {
            Ok(_) => Ok(()),
            Err(BuildFailure::Diagnostic(d)) => Err(GraphIndexFailureRef::Diagnostic(d)),
            Err(BuildFailure::Storage(e)) => Err(GraphIndexFailureRef::Storage(*e)),
        }
    }
    /// The complete original admission ledger.
    #[must_use]
    pub fn bounds(&self) -> GraphIndexBounds {
        self.bounds
    }
    /// Actual surviving backing capacities, for verification after construction.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.retained
    }
}

#[derive(Debug)]
pub(super) struct GraphIndex {
    pub src: Vec<SrcPin>,
    pub pos_of: Vec<u32>,
    pub cell_pairs: Vec<CellPair>,
}
impl GraphIndex {
    fn retained_bytes(&self) -> usize {
        self.src.capacity() * size_of::<SrcPin>()
            + self.pos_of.capacity() * size_of::<u32>()
            + self.cell_pairs.capacity() * size_of::<CellPair>()
    }
}
struct OrderMessage(SrcPin, SrcPin);
impl fmt::Display for OrderMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "source pins are not in ascending order: {} then {}",
            self.0.0, self.1.0
        )
    }
}
struct CellMessage(SrcPin, u32);
impl fmt::Display for CellMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pin {} names cell {}, which does not exist",
            self.0.0, self.1
        )
    }
}
#[derive(Debug)]
enum BuildFailure {
    Diagnostic(Diagnostic),
    Storage(GraphIndexStorageError),
}
impl From<GraphIndexStorageError> for BuildFailure {
    fn from(e: GraphIndexStorageError) -> Self {
        Self::Storage(e)
    }
}
struct Allocation {
    bounds: Option<GraphIndexBounds>,
}
impl Allocation {
    fn check(&self, job: &Job, stage: &'static str) -> Result<(), BuildFailure> {
        #[cfg(test)]
        tests::cancel_at(stage);
        if self.bounds.is_none() {
            return crate::build::checkpoint(Some(job), stage).map_err(BuildFailure::Diagnostic);
        }
        if crate::build::cancelled_at(job, stage) {
            Err(self.cancelled())
        } else {
            Ok(())
        }
    }
    fn cancelled(&self) -> BuildFailure {
        let Some(code) = craft_kernel::CODES
            .iter()
            .find(|c| c.code.as_str() == "KRN0003")
        else {
            return GraphIndexStorageError::Capacity("kernel_code").into();
        };
        self.failure(code.code.clone(), format_args!("{CANCELLED}"))
    }
    fn failure(&self, code: Code, args: fmt::Arguments<'_>) -> BuildFailure {
        let Some(bounds) = self.bounds else {
            return BuildFailure::Diagnostic(Diagnostic::new(code, args.to_string()));
        };
        let Ok(n) = formatted_len(args) else {
            return GraphIndexStorageError::Capacity("message").into();
        };
        if n > bounds.error_text {
            return GraphIndexStorageError::Capacity("message").into();
        }
        if let Err(e) = reserve_at("message") {
            return e.into();
        }
        let mut message = String::new();
        if message.try_reserve_exact(n).is_err() {
            return GraphIndexStorageError::Allocation("message").into();
        }
        if message.capacity() != n
            || (BoundedWriter {
                text: &mut message,
                limit: n,
            })
            .write_fmt(args)
            .is_err()
        {
            return GraphIndexStorageError::Capacity("message").into();
        }
        BuildFailure::Diagnostic(Diagnostic::new(code, message))
    }
    fn pin_position(&self, i: usize) -> Result<u32, BuildFailure> {
        u32::try_from(i).map_err(|_| self.failure(INVARIANT, format_args!("{PIN_RANGE}")))
    }
    fn limit(&self, site: &'static str) -> usize {
        self.bounds.map_or(usize::MAX, |b| match site {
            "source_ids" => b.counts.pins,
            "positions" => b.counts.positions,
            "cell_pairs" => b.counts.pairs,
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
            Err(GraphIndexStorageError::Capacity(site).into())
        } else {
            Ok(())
        }
    }
    fn vector<T>(&self, n: usize, site: &'static str) -> Result<Vec<T>, BuildFailure> {
        if self.bounds.is_none() {
            return Ok(Vec::with_capacity(n));
        }
        self.room(0, n, self.limit(site), site)?;
        reserve_at(site)?;
        let mut v = Vec::new();
        v.try_reserve_exact(n)
            .map_err(|_| GraphIndexStorageError::Allocation(site))?;
        if v.capacity() != n {
            return Err(GraphIndexStorageError::Capacity(site).into());
        }
        Ok(v)
    }
    fn push<T>(&self, v: &mut Vec<T>, value: T, site: &'static str) -> Result<(), BuildFailure> {
        self.room(v.len(), 1, self.limit(site).min(v.capacity()), site)?;
        v.push(value);
        Ok(())
    }
}

/// The original serial prefix, ending immediately before `graph.cell_csr.before`.
fn build_index(input: &GraphInput, job: &Job, a: &Allocation) -> Result<GraphIndex, BuildFailure> {
    if a.bounds.is_none() {
        job.check().map_err(BuildFailure::Diagnostic)?;
    } else if job.is_cancelled() {
        return Err(a.cancelled());
    }
    for w in input.pins.windows(2) {
        a.check(job, "graph.source_order")?;
        if w[0].id >= w[1].id {
            return Err(a.failure(
                INVARIANT,
                format_args!("{}", OrderMessage(w[0].id, w[1].id)),
            ));
        }
    }
    let mut src = a.vector(input.pins.len(), "source_ids")?;
    for p in &input.pins {
        a.check(job, "graph.source_pin")?;
        a.push(&mut src, p.id, "source_ids")?;
    }
    // Strict order was checked before allocating or indexing this sparse extent.
    let max_id = src.last().map_or(0, |p| p.0 as usize + 1);
    let mut pos_of = a.vector(max_id, "positions")?;
    for _ in 0..max_id {
        a.push(&mut pos_of, NONE, "positions")?;
    }
    for (i, p) in src.iter().enumerate() {
        a.check(job, "graph.position")?;
        a.room(
            p.0 as usize,
            1,
            a.limit("positions")
                .min(pos_of.len())
                .min(pos_of.capacity()),
            "positions",
        )?;
        pos_of[p.0 as usize] = a.pin_position(i)?;
    }
    let pairs = a.bounds.map_or(0, |b| b.counts.pairs);
    let mut cell_pairs = a.vector(pairs, "cell_pairs")?;
    for (i, p) in input.pins.iter().enumerate() {
        a.check(job, "graph.cell_pair")?;
        if let (Some(c), Some(k)) = (p.cell, p.lib_pin) {
            if c as usize >= input.cells.len() {
                return Err(a.failure(INVARIANT, format_args!("{}", CellMessage(p.id, c))));
            }
            a.push(&mut cell_pairs, (c, (k, a.pin_position(i)?)), "cell_pairs")?;
        }
    }
    Ok(GraphIndex {
        src,
        pos_of,
        cell_pairs,
    })
}
/// The serial prefix of the admitted path as a plain function: the reference the parallel one
/// is compared with.
#[cfg(test)]
pub(super) fn legacy_index(input: &GraphInput, job: &Job) -> Result<GraphIndex, Diagnostic> {
    build_index(input, job, &Allocation { bounds: None }).map_err(|e| match e {
        BuildFailure::Diagnostic(d) => d,
        BuildFailure::Storage(_) => unreachable!("ordinary storage cannot refuse"),
    })
}

/// The arrays of [`build_index`] in parallel, with the same errors in the same order: the first
/// pins out of order, the pin count, then the first pin that names a cell that does not exist.
pub(super) fn parallel_index(input: &GraphInput, job: &Job) -> Result<GraphIndex, Diagnostic> {
    job.check()?;
    let pins = &input.pins;
    let n = pins.len();
    if let Some(&i) =
        craft_kernel::compact(n.saturating_sub(1), |i| pins[i].id >= pins[i + 1].id).first()
    {
        let i = i as usize;
        return Err(Diagnostic::new(
            INVARIANT,
            OrderMessage(pins[i].id, pins[i + 1].id).to_string(),
        ));
    }
    job.check()?;
    let src = craft_kernel::map_range(n, |i| pins[i].id);
    let max_id = src.last().map_or(0, |p| p.0 as usize + 1);
    if u32::try_from(n).is_err() {
        return Err(Diagnostic::new(INVARIANT, PIN_RANGE));
    }
    let pos_of = craft_kernel::scatter(max_id, NONE, n, |i| {
        Some((src[i].0, u32::try_from(i).unwrap_or(NONE)))
    });
    job.check()?;
    let with_cell =
        craft_kernel::compact(n, |i| pins[i].cell.is_some() && pins[i].lib_pin.is_some());
    if let Some(&i) = craft_kernel::compact(with_cell.len(), |k| {
        let p = &pins[with_cell[k] as usize];
        p.cell.is_some_and(|c| c as usize >= input.cells.len())
    })
    .first()
    {
        let p = &pins[with_cell[i as usize] as usize];
        return Err(Diagnostic::new(
            INVARIANT,
            CellMessage(p.id, p.cell.unwrap_or(NONE)).to_string(),
        ));
    }
    let cell_pairs = craft_kernel::map_range(with_cell.len(), |k| {
        let p = &pins[with_cell[k] as usize];
        (
            p.cell.unwrap_or(NONE),
            (p.lib_pin.unwrap_or(0), with_cell[k]),
        )
    });
    Ok(GraphIndex {
        src,
        pos_of,
        cell_pairs,
    })
}
#[allow(
    clippy::unnecessary_wraps,
    reason = "test-only deterministic reservation failure injection"
)]
fn reserve_at(site: &'static str) -> Result<(), GraphIndexStorageError> {
    #[cfg(test)]
    if tests::fail_reserve(site) {
        return Err(GraphIndexStorageError::Allocation(site));
    }
    let _ = site;
    Ok(())
}

#[cfg(test)]
mod tests;
