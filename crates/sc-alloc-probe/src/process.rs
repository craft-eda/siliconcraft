//! Process-wide evidence for layouts routed through `Counting` `GlobalAlloc`.
//! Direct-System and custom-allocator paths require a separate source audit.
//! Runtime tags are source-audited test
//! assertions, not a general allocator ownership classifier.
use std::alloc::Layout;
use std::cell::Cell;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

const SLOTS: usize = 8192;
const PHASES: usize = 15;

/// Execution phase, independently recorded from allocation ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Phase {
    /// Task preparation.
    Prepare,
    /// Root dispatch.
    Dispatch,
    /// Sort leaf.
    Leaf,
    /// Copy traversal.
    Copy,
    /// Sort merge.
    Merge,
    /// Scan sums.
    ScanSum,
    /// Scan starts.
    ScanStart,
    /// Scan output.
    ScanWrite,
    /// CSR counts.
    CsrCount,
    /// CSR output.
    CsrWrite,
    /// Error preparation.
    Error,
    /// Task destruction.
    Drop,
    /// Audited runtime construction.
    RuntimeSetup,
    /// Audited worker scheduler.
    RuntimeWorker,
    /// Unknown execution.
    Unclassified,
}

/// The only ownership classes; runtime is the aggregate of audited roots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    TaskData,
    AuditedRayonRuntime,
    Unclassified,
}

/// Reasons evidence cannot be used. Each reason has its own fixed bit.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum Invalid {
    Nested,
    Reentry,
    Poisoned,
    Exhausted,
    Overflow,
    UnknownPointer,
    LayoutMismatch,
    AllocationFailure,
    ActiveTickets,
    LeakedTask,
    Unclassified,
    PhaseMismatch,
    StaleTicket,
}
/// Fixed invalid-reason bits.
#[derive(Clone, Copy, Debug, Default)]
pub struct InvalidBits(pub u64);
impl InvalidBits {
    /// Whether a particular reason occurred.
    #[must_use]
    pub const fn contains(self, reason: Invalid) -> bool {
        self.0 & (1 << reason as u8) != 0
    }
}
/// Allocation attempts and traversal evidence for one execution phase.
#[derive(Clone, Copy, Debug, Default)]
pub struct PhaseCounters {
    pub allocation_attempts: usize,
    pub requested_bytes: usize,
    pub entries: usize,
    pub visits: usize,
    pub retired_layouts: usize,
}
/// Allocation-free snapshot of cumulative evidence in the current window.
#[derive(Clone, Copy, Debug)]
pub struct ProcessSnapshot {
    pub phases: [PhaseCounters; PHASES],
    pub task_live_bytes: usize,
    pub task_peak_bytes: usize,
    pub runtime_live_bytes: usize,
    pub runtime_peak_bytes: usize,
    pub unclassified_live_bytes: usize,
    pub peak_bytes: usize,
    pub maximum_simultaneous_layouts: usize,
    pub invalid: InvalidBits,
}
impl ProcessSnapshot {
    const EMPTY: Self = Self {
        phases: [PhaseCounters {
            allocation_attempts: 0,
            requested_bytes: 0,
            entries: 0,
            visits: 0,
            retired_layouts: 0,
        }; PHASES],
        task_live_bytes: 0,
        task_peak_bytes: 0,
        runtime_live_bytes: 0,
        runtime_peak_bytes: 0,
        unclassified_live_bytes: 0,
        peak_bytes: 0,
        maximum_simultaneous_layouts: 0,
        invalid: InvalidBits(0),
    };
}
/// Completed window. Named runtime backing may remain live.
#[derive(Clone, Copy, Debug)]
pub struct ProcessMeasurement {
    pub snapshot: ProcessSnapshot,
}
impl ProcessMeasurement {
    /// True only for complete classified evidence with no task backing left.
    #[must_use]
    pub const fn valid(&self) -> bool {
        self.snapshot.invalid.0 == 0 && self.snapshot.task_live_bytes == 0
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Status {
    Empty,
    Pending,
    Live,
    Deallocating,
}
#[derive(Clone, Copy)]
struct Entry {
    pointer: usize,
    bytes: usize,
    align: usize,
    owner: Owner,
    phase: Phase,
    status: Status,
    generation: u64,
}
const EMPTY: Entry = Entry {
    pointer: 0,
    bytes: 0,
    align: 0,
    owner: Owner::Unclassified,
    phase: Phase::Unclassified,
    status: Status::Empty,
    generation: 0,
};
struct State {
    entries: [Entry; SLOTS],
    snapshot: ProcessSnapshot,
    generation: u64,
    layouts: usize,
    tickets: usize,
}
static STATE: Mutex<State> = Mutex::new(State {
    entries: [EMPTY; SLOTS],
    snapshot: ProcessSnapshot::EMPTY,
    generation: 0,
    layouts: 0,
    tickets: 0,
});
static ACTIVE: AtomicBool = AtomicBool::new(false);
static INVALID: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static TAG: Cell<Phase> = const { Cell::new(Phase::Unclassified) };
    static ENTERED: Cell<bool> = const { Cell::new(false) };
}
fn invalidate(reason: Invalid) {
    INVALID.fetch_or(1 << reason as u8, Ordering::Relaxed);
}
fn tag() -> Phase {
    TAG.try_with(Cell::get).unwrap_or(Phase::Unclassified)
}
fn locked<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    if ENTERED
        .try_with(|entered| entered.replace(true))
        .unwrap_or(true)
    {
        invalidate(Invalid::Reentry);
        return None;
    }
    let mut state = match STATE.lock() {
        Ok(state) => state,
        Err(poison) => {
            invalidate(Invalid::Poisoned);
            poison.into_inner()
        }
    };
    let result = f(&mut state);
    drop(state);
    let _ = ENTERED.try_with(|entered| entered.set(false));
    Some(result)
}
fn update<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    locked(|state| {
        if ACTIVE.load(Ordering::Acquire) {
            Some(f(state))
        } else {
            None
        }
    })
    .flatten()
}
fn add(value: &mut usize, amount: usize) {
    if let Some(sum) = value.checked_add(amount) {
        *value = sum;
    } else {
        invalidate(Invalid::Overflow);
    }
}
fn sub(value: &mut usize, amount: usize) {
    if let Some(sum) = value.checked_sub(amount) {
        *value = sum;
    } else {
        invalidate(Invalid::Overflow);
    }
}
impl State {
    fn charge(&mut self, owner: Owner, bytes: usize) {
        match owner {
            Owner::TaskData => {
                add(&mut self.snapshot.task_live_bytes, bytes);
                self.snapshot.task_peak_bytes = self
                    .snapshot
                    .task_peak_bytes
                    .max(self.snapshot.task_live_bytes);
            }
            Owner::AuditedRayonRuntime => {
                add(&mut self.snapshot.runtime_live_bytes, bytes);
                self.snapshot.runtime_peak_bytes = self
                    .snapshot
                    .runtime_peak_bytes
                    .max(self.snapshot.runtime_live_bytes);
            }
            Owner::Unclassified => {
                add(&mut self.snapshot.unclassified_live_bytes, bytes);
                invalidate(Invalid::Unclassified);
            }
        }
        let mut live = self.snapshot.task_live_bytes;
        add(&mut live, self.snapshot.runtime_live_bytes);
        add(&mut live, self.snapshot.unclassified_live_bytes);
        self.snapshot.peak_bytes = self.snapshot.peak_bytes.max(live);
        add(&mut self.layouts, 1);
        self.snapshot.maximum_simultaneous_layouts =
            self.snapshot.maximum_simultaneous_layouts.max(self.layouts);
    }
    fn retire(&mut self, ticket: Ticket) {
        if !self.check(ticket) {
            return;
        }
        let entry = self.entries[ticket.slot];
        add(
            &mut self.snapshot.phases[entry.phase as usize].retired_layouts,
            1,
        );
        match entry.owner {
            Owner::TaskData => sub(&mut self.snapshot.task_live_bytes, entry.bytes),
            Owner::AuditedRayonRuntime => sub(&mut self.snapshot.runtime_live_bytes, entry.bytes),
            Owner::Unclassified => sub(&mut self.snapshot.unclassified_live_bytes, entry.bytes),
        }
        sub(&mut self.layouts, 1);
        self.entries[ticket.slot].status = Status::Empty;
    }
    fn check(&self, ticket: Ticket) -> bool {
        if ticket.slot >= SLOTS
            || self.entries[ticket.slot].generation != ticket.generation
            || self.entries[ticket.slot].status == Status::Empty
        {
            invalidate(Invalid::StaleTicket);
            false
        } else {
            true
        }
    }
    fn reserve(
        &mut self,
        bytes: usize,
        align: usize,
        owner: Owner,
        phase: Phase,
    ) -> Option<Ticket> {
        let counters = &mut self.snapshot.phases[phase as usize];
        add(&mut counters.allocation_attempts, 1);
        add(&mut counters.requested_bytes, bytes);
        let Some(slot) = self
            .entries
            .iter()
            .position(|entry| entry.status == Status::Empty)
        else {
            invalidate(Invalid::Exhausted);
            return None;
        };
        let Some(generation) = self.generation.checked_add(1) else {
            invalidate(Invalid::Overflow);
            return None;
        };
        self.generation = generation;
        self.entries[slot] = Entry {
            pointer: 0,
            bytes,
            align,
            owner,
            phase,
            status: Status::Pending,
            generation,
        };
        self.charge(owner, bytes);
        add(&mut self.tickets, 1);
        Some(Ticket { slot, generation })
    }
    fn find(&mut self, pointer: usize, layout: Layout) -> Option<Ticket> {
        let Some(slot) = self
            .entries
            .iter()
            .position(|entry| entry.pointer == pointer && entry.status == Status::Live)
        else {
            invalidate(Invalid::UnknownPointer);
            return None;
        };
        let entry = &mut self.entries[slot];
        if entry.bytes != layout.size() || entry.align != layout.align() {
            invalidate(Invalid::LayoutMismatch);
        }
        entry.status = Status::Deallocating;
        add(&mut self.tickets, 1);
        Some(Ticket {
            slot,
            generation: entry.generation,
        })
    }
    fn publish(&mut self, ticket: Ticket, pointer: usize) {
        if !self.check(ticket) {
            return;
        }
        if pointer == 0 {
            invalidate(Invalid::AllocationFailure);
            self.retire(ticket);
        } else {
            self.entries[ticket.slot].pointer = pointer;
            self.entries[ticket.slot].status = Status::Live;
        }
        sub(&mut self.tickets, 1);
    }
}
fn owner(phase: Phase) -> Owner {
    match phase {
        Phase::RuntimeSetup | Phase::RuntimeWorker => Owner::AuditedRayonRuntime,
        Phase::Unclassified => Owner::Unclassified,
        _ => Owner::TaskData,
    }
}
/// Allocation-free tag guard. It cannot move to another thread.
pub struct PhaseGuard {
    previous: Phase,
    _thread: PhantomData<Rc<()>>,
}
impl Drop for PhaseGuard {
    fn drop(&mut self) {
        let _ = TAG.try_with(|tag| tag.set(self.previous));
    }
}
/// Enter a phase. Runtime phases require a separately audited adapter boundary.
#[must_use]
pub fn phase(phase: Phase) -> PhaseGuard {
    let previous = tag();
    let _ = TAG.try_with(|tag| tag.set(phase));
    update(|state| add(&mut state.snapshot.phases[phase as usize].entries, 1));
    PhaseGuard {
        previous,
        _thread: PhantomData,
    }
}
/// Record one independently counted algorithm visit and verify its tag.
pub fn visit(expected: Phase) {
    update(|state| {
        if tag() != expected {
            invalidate(Invalid::PhaseMismatch);
        }
        add(&mut state.snapshot.phases[expected as usize].visits, 1);
    });
}
/// Read the fixed counters without allocating.
#[must_use]
pub fn snapshot() -> ProcessSnapshot {
    locked(|state| {
        let mut snapshot = state.snapshot;
        snapshot.invalid = InvalidBits(INVALID.load(Ordering::Relaxed));
        snapshot
    })
    .unwrap_or_else(|| {
        let mut snapshot = ProcessSnapshot::EMPTY;
        snapshot.invalid = InvalidBits(INVALID.load(Ordering::Relaxed));
        snapshot
    })
}
struct Window;
impl Drop for Window {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}
/// Measure a quiescent process window. All task backing must die inside it.
/// Initialize fixtures before entry and do not destroy them during the window.
/// The mutex is initialized and locked/unlocked before hooks are enabled.
/// Run in an isolated process with no concurrent legacy `measure_peak` window
/// on any thread. Lexically nested windows are rejected; another thread's
/// already active legacy TLS window cannot be detected by this ledger.
pub fn measure(operation: impl FnOnce()) -> ProcessMeasurement {
    // This first lock initializes the pinned platform mutex outside the window.
    let _ = locked(|_| ());
    if ACTIVE.load(Ordering::Acquire) || crate::peak::reject_process_window() {
        invalidate(Invalid::Nested);
        operation();
        let mut snapshot = snapshot();
        snapshot.invalid.0 |= 1 << Invalid::Nested as u8;
        return ProcessMeasurement { snapshot };
    }
    let started = locked(|state| {
        if ACTIVE.load(Ordering::Acquire) {
            invalidate(Invalid::Nested);
            return false;
        }
        state.entries.fill(EMPTY);
        state.snapshot = ProcessSnapshot::EMPTY;
        state.layouts = 0;
        state.tickets = 0;
        INVALID.store(0, Ordering::Relaxed);
        ACTIVE.store(true, Ordering::Release);
        true
    })
    .unwrap_or(false);
    if !started {
        operation();
        return ProcessMeasurement {
            snapshot: snapshot(),
        };
    }
    let guard = Window;
    operation();
    let _ = locked(|state| {
        if state.tickets != 0 {
            invalidate(Invalid::ActiveTickets);
        }
        if state.snapshot.task_live_bytes != 0 {
            invalidate(Invalid::LeakedTask);
        }
        ACTIVE.store(false, Ordering::Release);
    });
    drop(guard);
    ProcessMeasurement {
        snapshot: snapshot(),
    }
}
pub(super) fn reject_legacy_window() -> bool {
    if ACTIVE.load(Ordering::Acquire) {
        invalidate(Invalid::Nested);
        true
    } else {
        false
    }
}
#[derive(Clone, Copy)]
pub(super) struct Ticket {
    slot: usize,
    generation: u64,
}
pub(super) fn alloc_begin(layout: Layout) -> Option<Ticket> {
    update(|state| {
        let phase = tag();
        state.reserve(layout.size(), layout.align(), owner(phase), phase)
    })
    .flatten()
}
pub(super) fn alloc_finish(ticket: Option<Ticket>, pointer: *mut u8) {
    if let Some(ticket) = ticket {
        update(|state| state.publish(ticket, pointer as usize));
    }
}
pub(super) fn free_begin(pointer: *mut u8, layout: Layout) -> Option<Ticket> {
    update(|state| state.find(pointer as usize, layout)).flatten()
}
pub(super) fn free_finish(ticket: Option<Ticket>) {
    if let Some(ticket) = ticket {
        update(|state| {
            state.retire(ticket);
            sub(&mut state.tickets, 1);
        });
    }
}
pub(super) fn realloc_begin(
    pointer: *mut u8,
    layout: Layout,
    bytes: usize,
) -> (Option<Ticket>, Option<Ticket>) {
    update(|state| {
        let old = state.find(pointer as usize, layout);
        let ownership = old.map_or_else(|| owner(tag()), |ticket| state.entries[ticket.slot].owner);
        let new = state.reserve(bytes, layout.align(), ownership, tag());
        (old, new)
    })
    .unwrap_or((None, None))
}
pub(super) fn realloc_finish(tickets: (Option<Ticket>, Option<Ticket>), pointer: *mut u8) {
    update(|state| {
        if let Some(old) = tickets.0 {
            if pointer.is_null() {
                if state.check(old) {
                    state.entries[old.slot].status = Status::Live;
                }
            } else {
                state.retire(old);
            }
            sub(&mut state.tickets, 1);
        }
        if let Some(new) = tickets.1 {
            state.publish(new, pointer as usize);
        }
    });
}
#[cfg(test)]
mod tests;
