//! Fault hooks of the tests of the read sets of the resolution: each one drops or widens one
//! rule of [`super::log`] so that a test can show the rule is needed. `fault!(Name)` is `false`
//! outside the tests and costs nothing there.
//!
//! The flag is one for the process, so that a worker thread of the code under test sees it as
//! the thread of the test does. A test that sets a fault runs alone in its process (the test
//! runner is `cargo nextest`, one process for each test).

/// Whether the fault `Name` is on. Always `false` outside the tests.
macro_rules! fault {
    ($v:ident) => {{
        #[cfg(test)]
        {
            $crate::cons::fault::is_on($crate::cons::fault::Fault::$v)
        }
        #[cfg(not(test))]
        {
            false
        }
    }};
}
pub(crate) use fault;

#[cfg(test)]
pub(crate) use imp::{Fault, is_on, set};

#[cfg(test)]
mod imp {
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A rule of the read sets that a test can break.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Fault {
        /// The guard of a lookup is false for every new object.
        GuardFalse,
        /// The filter of a query also guards the lookups of its anchors (`-of_objects`).
        GuardOnAnchor,
        /// An empty lookup is logged with its guard.
        EmptyGuarded,
        /// A new object is matched by its first name only, not by all names a lookup uses.
        FirstNameOnly,
        /// The anchor pins and cells whose connectivity was read are not kept.
        AnchorsDropped,
        /// The pins that moved onto or off a net are not tested against the anchors.
        ShiftedDropped,
        /// The cells of the instances an edit adds or connects otherwise are not tested
        /// against the anchors.
        TouchedDropped,
        /// The hierarchy pin names of an edit (`topo.boundary`) are not reported.
        HierNamesDropped,
        /// The pin of a boundary buffer that `boundary_input_net` read is not an anchor.
        BoundaryInputAnchorDropped,
        /// The nets a query read (the pins of a net, the net of a pin or of the pins of a
        /// cell) are not logged.
        NetReadsUnlogged,
        /// The register set is logged as a lookup of registers.
        SeqSetLogged,
        /// The register flag of a new cell is false.
        RegisterAlwaysFalse,
        /// The names the far side of a recorded hierarchy pin looked up are not logged.
        FarNamesUnlogged,
        /// A guarded lookup that kept no object holds none of its objects as found (they are
        /// its only ones: removing them empties the lookup).
        FilteredAllDropped,
        /// A replayed object specification costs the steps its first evaluation spent, not what
        /// the evaluation costs once the memo of the lookups has them.
        ReplayColdCost,
        /// A filter whose chunks spent more than the budget keeps the answer of the chunks (and the
        /// chunks have no shared budget, as with `ChunksUnbounded`).
        ChunksIgnoreBudget,
        /// The chunks of a filter judge with no shared budget, so a filter over its budget
        /// judges the whole list before the serial loop reports it.
        ChunksUnbounded,
        /// A replayed filtered specification does not write down the groups an earlier query
        /// left pending.
        ReplayNoSettle,
        /// No specification is stored: every one is evaluated (the reference of the replay tests).
        NoSpecMemo,
        /// A replay that the remaining budget cannot pay is made all the same.
        ReplayUnpaid,
        /// A specification is stored whatever came with its evaluation (notes, rows, constants).
        ReplayNoisy,
        /// A query that fails leaves the groups of its lookups pending.
        PendingLeftOnReturn,
        /// The log taken at the end of a walk leaves the groups still pending out.
        PendingLeftAtEnd,
        /// The check of a pad net reads the old nets of all pins of a reconnected cell, not of
        /// the pins that moved.
        PadNetsAllPins,
        /// The check of a pad net does not read the old nets of the pins that moved.
        PadNetMovedDropped,
        /// The check of a pad net does not read the old nets of the pins of removed cells.
        PadNetRemovedDropped,
        /// A dissolved net that a lookup returned builds the resolution again.
        PatchDissolvedRebuilds,
        /// A resolution whose case analysis differs is patched in.
        PatchCaseIgnored,
        /// A resolution whose exceptions have another shape is patched in.
        PatchShapeIgnored,
        /// The vertices that join or leave a `-through` list are not marked.
        PatchThroughUnmarked,
        /// The vertices that join or leave a `-from` list are marked, but not the ends of the
        /// cut arcs that start there.
        PatchFromPinOnly,
        /// The endpoints that join or leave a `-to` list are not checked again.
        PatchToUnmarked,
        /// The endpoints of a `-to` list of a tracked exception (with a `-from` or
        /// `-through`) are not checked again: only the exceptions that the index of `-to` pins
        /// holds are.
        PatchToTrackedDropped,
        /// The latches that join or leave a `-to` list are not settled again.
        PatchLatchUnsettled,
        /// The flags of the endpoints that are timed are not computed again.
        PatchConstrainedKept,
        /// A resolution whose port tables differ is patched in.
        PatchPortsIgnored,
        /// The notes of the resolution are not spliced into the notes of the build.
        PatchNotesKept,
        /// The log of the queries of the old resolution is kept.
        PatchLogKept,
        /// The ports of the query log keep their numbers when an edit moves the first port.
        PortsNotRenumbered,
        /// The `set_dont_touch` records of the old resolution are kept.
        PatchDontTouchKept,
        /// The marks of `-through` lists are dropped when more than one thread runs (a test
        /// that the comparison between thread counts can fail).
        PatchMarksLostAtManyThreads,
        /// The marks go to the first scenario only.
        PatchFirstScenarioOnly,
        /// An edit of a net that the clock pre-pass reads leaves the clock times as they are.
        ClockNetUnmarked,
        /// A member whose clock time changed is not marked for the forward pass.
        ClockNoMember,
        /// A pin where a clock starts as data and whose clock time changed is not marked.
        ClockNoStart,
        /// The pins behind the clock-to-output arcs of a clock pin whose clock time changed are
        /// not marked.
        ClockNoLaunch,
        /// The endpoints of the check arcs of a clock pin whose clock time changed are not
        /// checked again.
        ClockNoEnds,
        /// The latches whose enable pin has another clock time are not settled again.
        ClockNoLatch,
        /// The ports of the I/O delays that refer to a pin whose clock time changed are not
        /// marked.
        ClockNoIoRef,
        /// A change of the insertion delay of a generated clock is not seen.
        ClockIgnoresInsertion,
        /// The clock times are refreshed in the first scenario only.
        ClockFirstScenarioOnly,
        /// A pin whose latency annotation changed is not marked.
        AnnotNotMarked,
    }

    static ON: AtomicU32 = AtomicU32::new(0);

    /// Whether `f` is on.
    pub(crate) fn is_on(f: Fault) -> bool {
        ON.load(Ordering::Relaxed) == f as u32 + 1
    }

    /// Turns `f` on until the returned guard drops.
    pub(crate) fn set(f: Fault) -> Reset {
        ON.store(f as u32 + 1, Ordering::Relaxed);
        Reset
    }

    /// Turns the fault off when dropped.
    pub(crate) struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            ON.store(0, Ordering::Relaxed);
        }
    }
}
