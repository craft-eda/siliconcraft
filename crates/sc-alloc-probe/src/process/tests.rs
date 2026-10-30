use super::*;

fn layout(bytes: usize) -> Layout {
    match Layout::from_size_align(bytes, 8) {
        Ok(layout) => layout,
        Err(error) => panic!("test layout: {error}"),
    }
}
fn ptr(address: usize) -> *mut u8 {
    address as *mut u8
}

// Removing old-plus-new charging, generation identity, or failure rollback breaks these.
#[test]
fn realloc_overlap_in_place_moved_and_failed() {
    for address in [16, 32, 0] {
        let mut during = 0;
        let measured = measure(|| {
            let _phase = phase(Phase::Prepare);
            let first = alloc_begin(layout(32));
            alloc_finish(first, ptr(16));
            let tickets = realloc_begin(ptr(16), layout(32), 64);
            during = snapshot().task_live_bytes;
            realloc_finish(tickets, ptr(address));
            let (address, bytes) = if address == 0 {
                (16, 32)
            } else {
                (address, 64)
            };
            free_finish(free_begin(ptr(address), layout(bytes)));
        });
        assert_eq!(during, 96);
        assert_eq!(measured.snapshot.task_peak_bytes, 96);
        assert_eq!(measured.snapshot.maximum_simultaneous_layouts, 2);
        assert_eq!(measured.snapshot.task_live_bytes, 0);
        assert_eq!(
            measured
                .snapshot
                .invalid
                .contains(Invalid::AllocationFailure),
            address == 0
        );
        assert_eq!(measured.valid(), address != 0);
    }
}

#[test]
fn retiring_address_can_be_reused_before_free_finishes() {
    let measured = measure(|| {
        let _phase = phase(Phase::Prepare);
        alloc_finish(alloc_begin(layout(32)), ptr(16));
        let old = free_begin(ptr(16), layout(32));
        alloc_finish(alloc_begin(layout(64)), ptr(16));
        assert_eq!(snapshot().task_live_bytes, 96);
        free_finish(old);
        assert_eq!(snapshot().task_live_bytes, 64);
        free_finish(free_begin(ptr(16), layout(64)));
    });
    assert!(measured.valid(), "{measured:?}");
}

#[test]
fn invalid_reasons_are_explicit() {
    let failed = measure(|| {
        let _phase = phase(Phase::Prepare);
        alloc_finish(alloc_begin(layout(32)), ptr(0));
    });
    assert!(failed.snapshot.invalid.contains(Invalid::AllocationFailure));
    let unknown = measure(|| {
        free_begin(ptr(16), layout(32));
    });
    assert!(unknown.snapshot.invalid.contains(Invalid::UnknownPointer));
    let mismatch = measure(|| {
        let _phase = phase(Phase::Prepare);
        alloc_finish(alloc_begin(layout(32)), ptr(16));
        free_finish(free_begin(ptr(16), layout(64)));
    });
    assert!(mismatch.snapshot.invalid.contains(Invalid::LayoutMismatch));
    let recursive = measure(|| {
        locked(|_| {
            alloc_begin(layout(32));
        });
    });
    assert!(recursive.snapshot.invalid.contains(Invalid::Reentry));
    let overflow = measure(|| {
        locked(|state| {
            state.generation = u64::MAX;
        });
        alloc_begin(layout(32));
    });
    assert!(overflow.snapshot.invalid.contains(Invalid::Overflow));
    locked(|state| {
        state.generation = 0;
    });
    let overflow = measure(|| {
        locked(|state| {
            state.snapshot.phases[Phase::Prepare as usize].entries = usize::MAX;
        });
        let _phase = phase(Phase::Prepare);
    });
    assert!(overflow.snapshot.invalid.contains(Invalid::Overflow));
    let full = measure(|| {
        let _phase = phase(Phase::RuntimeSetup);
        for address in 1..=SLOTS + 1 {
            alloc_finish(alloc_begin(layout(8)), ptr(address));
        }
    });
    assert!(full.snapshot.invalid.contains(Invalid::Exhausted));
    let active = measure(|| {
        let _phase = phase(Phase::Prepare);
        alloc_begin(layout(32));
    });
    assert!(active.snapshot.invalid.contains(Invalid::ActiveTickets));
    let leaked = measure(|| {
        let _phase = phase(Phase::Prepare);
        alloc_finish(alloc_begin(layout(32)), ptr(16));
    });
    assert!(leaked.snapshot.invalid.contains(Invalid::LeakedTask));
    let unclassified = measure(|| {
        alloc_finish(alloc_begin(layout(8)), ptr(16));
        free_finish(free_begin(ptr(16), layout(8)));
    });
    assert!(
        unclassified
            .snapshot
            .invalid
            .contains(Invalid::Unclassified)
    );
    let phase_mismatch = measure(|| {
        visit(Phase::Copy);
    });
    assert!(
        phase_mismatch
            .snapshot
            .invalid
            .contains(Invalid::PhaseMismatch)
    );
}

#[test]
fn free_uses_creation_owner_and_phase_guards_restore() {
    let measured = measure(|| {
        {
            let _phase = phase(Phase::Prepare);
            alloc_finish(alloc_begin(layout(32)), ptr(16));
        }
        assert_eq!(tag(), Phase::Unclassified);
        let _runtime = phase(Phase::RuntimeWorker);
        free_finish(free_begin(ptr(16), layout(32)));
        alloc_finish(alloc_begin(layout(64)), ptr(32));
    });
    assert!(measured.valid(), "{measured:?}");
    assert_eq!(measured.snapshot.task_peak_bytes, 32);
    assert_eq!(measured.snapshot.runtime_live_bytes, 64);
}

#[test]
fn stale_generation_and_poison_are_invalid_evidence() {
    let stale = measure(|| {
        let _phase = phase(Phase::Prepare);
        let old = alloc_begin(layout(32));
        alloc_finish(old, ptr(16));
        free_finish(free_begin(ptr(16), layout(32)));
        let new = alloc_begin(layout(64));
        alloc_finish(old, ptr(32));
        alloc_finish(new, ptr(48));
        free_finish(free_begin(ptr(48), layout(64)));
    });
    assert!(stale.snapshot.invalid.contains(Invalid::StaleTicket));
    let result = std::panic::catch_unwind(|| {
        let _lock = match STATE.lock() {
            Ok(lock) => lock,
            Err(error) => error.into_inner(),
        };
        panic!("deliberate ledger poison");
    });
    assert!(result.is_err());
    let poison = measure(|| {
        let _phase = phase(Phase::Prepare);
        alloc_finish(alloc_begin(layout(32)), ptr(16));
        free_finish(free_begin(ptr(16), layout(32)));
    });
    assert!(poison.snapshot.invalid.contains(Invalid::Poisoned));
    assert_eq!(poison.snapshot.task_live_bytes, 0);
    STATE.clear_poison();
}
