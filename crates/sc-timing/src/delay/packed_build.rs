//! Admission for the requested heap layouts of packed library construction.
//!
//! This constructor has no Timer or deadline certificate. Caller allocations in
//! the admission callback and allocations initiated through a borrowed `PackedLib`
//! (for example cloning it or formatting fallback notes) are outside its ledger.
use std::collections::HashMap;
use std::fmt::{self, Write};
use std::mem::size_of;

use sc_api::diag::{Code, Diagnostic};
use sc_db::LibSet;
use sc_db::accounting::{AccountingError, fresh_hash_map_layout, fresh_vec_layout};
use sc_db::library::{FittedDelay, Nldm};
use sc_kernel::Job;

use super::packed::{ArcRec, CellRec, PackedLib, PinRec, Six, UNTIMED};

const CANCELLED_MESSAGE: &str = "job cancelled";

#[cfg(test)]
pub(super) fn inject_reserve_failure(at: Option<usize>) {
    tests::inject_reserve_failure(at);
}

/// Allocation-free inspection failure. Rendering a diagnostic is a caller operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackedPlanError {
    /// The job was cancelled.
    Cancelled,
    /// A count or requested allocation exceeded its address range.
    Overflow,
    /// The compiler or target has no audited allocation model.
    UnsupportedLayout,
}
impl From<AccountingError> for PackedPlanError {
    fn from(error: AccountingError) -> Self {
        match error {
            AccountingError::UnsupportedLayout => Self::UnsupportedLayout,
            AccountingError::Overflow => Self::Overflow,
        }
    }
}

/// Failure before charged construction begins.
#[derive(Debug, PartialEq, Eq)]
pub enum PackedAdmissionError<E> {
    /// The job was cancelled before calling the admission callback.
    Cancelled,
    /// The admission callback refused the requested peak, unchanged.
    Refused(E),
}

/// An allocation-free construction failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackedStorageError {
    /// A fallible reservation failed at the named site.
    Allocation(&'static str),
    /// An internal write or capacity differed from its inspected bound.
    Capacity(&'static str),
}

/// Borrowed failure, owned by the same retained admission as successful output.
#[derive(Clone, Copy, Debug)]
pub enum PackedFailureRef<'a> {
    /// An engine diagnostic with its complete message.
    Diagnostic(&'a Diagnostic),
    /// An allocation-free storage failure.
    Storage(PackedStorageError),
}

/// Named upper bounds on requested application heap layouts, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedBuildBounds {
    /// Five output vector backings, including inline name headers and fits.
    pub arrays: usize,
    /// Backings of copied master and pin names.
    pub names: usize,
    /// Temporary pointer-to-six-tables map.
    pub table_map: usize,
    /// Temporary pointer-to-fit-offset map.
    pub fit_map: usize,
    /// Seven Diagnostic headers and the possible note text backings.
    pub notes: usize,
    /// Largest live engine diagnostic message. Formatting scratch is on the stack.
    pub error_text: usize,
    /// Sum of all simultaneous output and temporary owners.
    pub peak: usize,
    /// Output upper bound after both temporary maps are dropped.
    pub retained: usize,
    pub(super) counts: Counts,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    pub cells: usize,
    pub pins: usize,
    pub arcs: usize,
    pub fits: usize,
    pub data: usize,
}

/// An allocation-free plan bound to its immutable input borrow.
///
/// A plan has no input substitution method and cannot outlive mutation of its input.
///
/// ```compile_fail
/// use sc_timing::delay::PackedBuildPlan;
/// use sc_kernel::Job;
/// let mut libs = sc_db::LibSet { corner: String::new(), libs: Vec::new() };
/// let job = Job::default();
/// let plan = PackedBuildPlan::inspect(&libs, &job).unwrap();
/// libs.libs.clear();
/// let _ = plan.materialize(&job, |_| Ok::<_, ()>(()));
/// ```
pub struct PackedBuildPlan<'a> {
    libs: &'a LibSet,
    bounds: PackedBuildBounds,
}

fn add(a: usize, b: usize) -> Result<usize, PackedPlanError> {
    a.checked_add(b).ok_or(PackedPlanError::Overflow)
}
fn check(job: &Job, stage: &'static str) -> Result<(), PackedPlanError> {
    if crate::build::cancelled_at(job, stage) {
        Err(PackedPlanError::Cancelled)
    } else {
        Ok(())
    }
}

impl<'a> PackedBuildPlan<'a> {
    /// Inspect all loaded masters, including unused ones, without allocating.
    /// Shared tables and fits are counted once per arc for an upper bound.
    ///
    /// # Errors
    /// Returns fixed cancellation, overflow or unsupported-layout errors.
    pub fn inspect(libs: &'a LibSet, job: &Job) -> Result<Self, PackedPlanError> {
        check(job, "packed.plan.entry")?;
        fresh_vec_layout::<u8>(0)?;
        let census = crate::build::inspect_libraries(
            libs,
            |stage| check(job, stage),
            |_| PackedPlanError::Overflow,
        )?;
        let counts = Counts {
            cells: census.library_masters as usize,
            pins: census.library_pins as usize,
            arcs: census.library_arcs as usize,
            fits: census.library_fits as usize,
            data: census.table_elements as usize,
        };
        let names = census.library_name_bytes;
        let mut errors = CANCELLED_MESSAGE.len();
        let mut untimed = [0u64; UNTIMED.len()];
        for loaded in &libs.libs {
            check(job, "packed.plan.library")?;
            for master in &loaded.library.masters {
                check(job, "packed.plan.master")?;
                for arc in &master.arcs {
                    check(job, "packed.plan.arc")?;
                    if let Some(i) = UNTIMED.iter().position(|(kind, _)| *kind == arc.kind) {
                        untimed[i] = untimed[i].checked_add(1).ok_or(PackedPlanError::Overflow)?;
                    }
                    errors = errors.max(super::packed::error_text_bound(master, arc)?);
                }
            }
        }
        let arrays = [
            fresh_vec_layout::<CellRec>(counts.cells)?.size(),
            fresh_vec_layout::<PinRec>(counts.pins)?.size(),
            fresh_vec_layout::<ArcRec>(counts.arcs)?.size(),
            fresh_vec_layout::<FittedDelay>(counts.fits)?.size(),
            fresh_vec_layout::<f64>(counts.data)?.size(),
        ]
        .into_iter()
        .try_fold(0, add)?;
        let table_map = fresh_hash_map_layout::<*const Nldm, Six>(counts.arcs)?.size();
        let fit_map = fresh_hash_map_layout::<*const FittedDelay, u32>(counts.fits)?.size();
        let mut notes = fresh_vec_layout::<Diagnostic>(UNTIMED.len())?.size();
        for ((kind, issue), n) in UNTIMED.iter().zip(untimed) {
            if n != 0 {
                notes = add(
                    notes,
                    formatted_len(format_args!(
                        "{n} arcs of kind {kind:?} are not timed in M1a (tracked in {issue})"
                    ))?,
                )?;
            }
        }
        fresh_vec_layout::<u8>(names)?;
        fresh_vec_layout::<u8>(errors)?;
        let retained = [arrays, names, notes, errors]
            .into_iter()
            .try_fold(0, add)?;
        let peak = [retained, table_map, fit_map]
            .into_iter()
            .try_fold(0, add)?;
        check(job, "packed.plan.done")?;
        Ok(Self {
            libs,
            bounds: PackedBuildBounds {
                arrays,
                names,
                table_map,
                fit_map,
                notes,
                error_text: errors,
                peak,
                retained,
                counts,
            },
        })
    }

    /// The fixed-size byte ledger.
    #[must_use]
    pub fn bounds(&self) -> PackedBuildBounds {
        self.bounds
    }

    /// Admit the complete peak, then build with no collection growth.
    ///
    /// The callback is an external accounting boundary. Its own allocations are
    /// the caller's responsibility. Full peak credit is retained for either
    /// success or failure until all charged payload has been destroyed.
    ///
    /// # Errors
    /// Cancellation before admission or the callback's unchanged refusal.
    pub fn materialize<G, E>(
        self,
        job: &Job,
        admit: impl FnOnce(usize) -> Result<G, E>,
    ) -> Result<AdmittedPacked<G>, PackedAdmissionError<E>> {
        if job.is_cancelled() {
            return Err(PackedAdmissionError::Cancelled);
        }
        let guard = admit(self.bounds.peak).map_err(PackedAdmissionError::Refused)?;
        let outcome = PackedLib::build_bounded(self.libs, job, self.bounds);
        let retained = match &outcome {
            Ok((packed, notes)) => {
                packed_retained(packed)
                    + notes.capacity() * size_of::<Diagnostic>()
                    + notes.iter().map(|d| d.message.capacity()).sum::<usize>()
            }
            Err(BuildFailure::Diagnostic(d)) => d.message.capacity(),
            Err(BuildFailure::Storage(_)) => 0,
        };
        Ok(AdmittedPacked {
            outcome,
            guard,
            bounds: self.bounds,
            retained,
        })
    }
}

/// Immutable charged output. Charged fields are declared before the guard so
/// Rust destroys them first, including during unwind. There is no extracting,
/// mutable or Clone API.
///
/// ```compile_fail
/// use sc_timing::delay::PackedBuildPlan;
/// use sc_kernel::Job;
/// let libs = sc_db::LibSet { corner: String::new(), libs: Vec::new() };
/// let job = Job::default();
/// let mut packed = PackedBuildPlan::inspect(&libs, &job).unwrap()
///     .materialize(&job, |_| Ok::<_, ()>(())).unwrap();
/// packed.outcome().unwrap().0.data.push(1.0);
/// ```
pub struct AdmittedPacked<G> {
    outcome: Result<(PackedLib, Vec<Diagnostic>), BuildFailure>,
    #[allow(
        dead_code,
        reason = "retains caller credit until charged payload has dropped"
    )]
    guard: G,
    bounds: PackedBuildBounds,
    retained: usize,
}
impl<G> AdmittedPacked<G> {
    /// Borrow the packed arrays and notes, or the charged failure.
    ///
    /// # Errors
    /// The engine diagnostic or fixed storage failure from construction.
    pub fn outcome(&self) -> Result<(&PackedLib, &[Diagnostic]), PackedFailureRef<'_>> {
        match &self.outcome {
            Ok((packed, notes)) => Ok((packed, notes)),
            Err(BuildFailure::Diagnostic(d)) => Err(PackedFailureRef::Diagnostic(d)),
            Err(BuildFailure::Storage(e)) => Err(PackedFailureRef::Storage(*e)),
        }
    }
    /// The original peak and retained upper bounds.
    #[must_use]
    pub fn bounds(&self) -> PackedBuildBounds {
        self.bounds
    }
    /// Actual returned vector and String capacities, for verification only.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.retained
    }
}

fn packed_retained(p: &PackedLib) -> usize {
    p.data.capacity() * size_of::<f64>()
        + p.cells.capacity() * size_of::<CellRec>()
        + p.pins.capacity() * size_of::<PinRec>()
        + p.arcs.capacity() * size_of::<ArcRec>()
        + p.fits.capacity() * size_of::<FittedDelay>()
        + p.cells.iter().map(|c| c.name.capacity()).sum::<usize>()
        + p.pins.iter().map(|p| p.name.capacity()).sum::<usize>()
}

pub(super) enum BuildFailure {
    Diagnostic(Diagnostic),
    Storage(PackedStorageError),
}
impl From<Diagnostic> for BuildFailure {
    fn from(diagnostic: Diagnostic) -> Self {
        Self::Diagnostic(diagnostic)
    }
}
impl From<PackedStorageError> for BuildFailure {
    fn from(error: PackedStorageError) -> Self {
        Self::Storage(error)
    }
}

pub(super) struct Allocation {
    pub bounds: Option<PackedBuildBounds>,
}
impl Allocation {
    pub fn checkpoint(&self, job: Option<&Job>, stage: &'static str) -> Result<(), BuildFailure> {
        if self.bounds.is_none() {
            return crate::build::checkpoint(job, stage).map_err(Into::into);
        }
        let Some(job) = job else {
            return Err(PackedStorageError::Capacity("job").into());
        };
        if !crate::build::cancelled_at(job, stage) {
            return Ok(());
        }
        let code = sc_kernel::CODES
            .iter()
            .find(|info| info.code.as_str() == "KRN0003")
            .ok_or(PackedStorageError::Capacity("cancelled_code"))?;
        Err(self.failure(code.code.clone(), format_args!("{CANCELLED_MESSAGE}")))
    }
    pub fn failure(&self, code: Code, args: fmt::Arguments<'_>) -> BuildFailure {
        if let Some(bounds) = self.bounds {
            match formatted_len(args) {
                Ok(n) if n <= bounds.error_text => {}
                _ => return PackedStorageError::Capacity("error_text").into(),
            }
        }
        match self.diagnostic(code, args) {
            Ok(d) => BuildFailure::Diagnostic(d),
            Err(e) => e,
        }
    }
    pub fn reserve<T>(
        &self,
        v: &mut Vec<T>,
        n: usize,
        site: &'static str,
    ) -> Result<(), BuildFailure> {
        if self.bounds.is_some() {
            reserve_at(site)?;
            v.try_reserve_exact(n)
                .map_err(|_| PackedStorageError::Allocation(site))?;
            if v.capacity() != n {
                return Err(PackedStorageError::Capacity(site).into());
            }
        }
        Ok(())
    }
    pub fn map<K: Eq + std::hash::Hash, V>(
        &self,
        map: &mut HashMap<K, V>,
        n: usize,
        site: &'static str,
    ) -> Result<(), BuildFailure> {
        if self.bounds.is_some() {
            reserve_at(site)?;
            map.try_reserve(n)
                .map_err(|_| PackedStorageError::Allocation(site))?;
        }
        Ok(())
    }
    pub fn room(
        &self,
        len: usize,
        additional: usize,
        limit: usize,
        site: &'static str,
    ) -> Result<(), BuildFailure> {
        if self.bounds.is_some() && len.checked_add(additional).is_none_or(|n| n > limit) {
            return Err(PackedStorageError::Capacity(site).into());
        }
        Ok(())
    }
    pub fn name(&self, source: &str) -> Result<String, BuildFailure> {
        if self.bounds.is_none() {
            return Ok(source.to_owned());
        }
        let mut value = String::new();
        reserve_at("name")?;
        value
            .try_reserve_exact(source.len())
            .map_err(|_| PackedStorageError::Allocation("name"))?;
        if value.capacity() != source.len() {
            return Err(PackedStorageError::Capacity("name").into());
        }
        value.push_str(source);
        Ok(value)
    }
    pub fn diagnostic(
        &self,
        code: Code,
        args: fmt::Arguments<'_>,
    ) -> Result<Diagnostic, BuildFailure> {
        if self.bounds.is_none() {
            return Ok(Diagnostic::new(code, args.to_string()));
        }
        let n = formatted_len(args).map_err(|_| PackedStorageError::Capacity("message"))?;
        // Notes and errors have separate ledger entries; the caller checks the note count.
        let mut message = String::new();
        reserve_at("message")?;
        message
            .try_reserve_exact(n)
            .map_err(|_| PackedStorageError::Allocation("message"))?;
        if message.capacity() != n {
            return Err(PackedStorageError::Capacity("message").into());
        }
        BoundedWriter {
            text: &mut message,
            limit: n,
        }
        .write_fmt(args)
        .map_err(|_| PackedStorageError::Capacity("message"))?;
        Ok(Diagnostic::new(code, message))
    }
}
struct BoundedWriter<'a> {
    text: &'a mut String,
    limit: usize,
}
impl Write for BoundedWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self
            .text
            .len()
            .checked_add(s.len())
            .is_none_or(|n| n > self.limit)
        {
            return Err(fmt::Error);
        }
        self.text.push_str(s);
        Ok(())
    }
}
pub(super) fn formatted_len(args: fmt::Arguments<'_>) -> Result<usize, PackedPlanError> {
    struct Counter(usize);
    impl Write for Counter {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0 = self.0.checked_add(s.len()).ok_or(fmt::Error)?;
            Ok(())
        }
    }
    let mut counter = Counter(0);
    counter
        .write_fmt(args)
        .map_err(|_| PackedPlanError::Overflow)?;
    Ok(counter.0)
}
#[allow(
    clippy::unnecessary_wraps,
    reason = "test-only deterministic reservation failure injection"
)]
fn reserve_at(site: &'static str) -> Result<(), PackedStorageError> {
    #[cfg(test)]
    if tests::fail_reserve() {
        return Err(PackedStorageError::Allocation(site));
    }
    let _ = site;
    Ok(())
}

#[cfg(test)]
mod tests;
