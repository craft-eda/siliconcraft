---
title: Kernel allocation ownership witness
description: Isolated requested-layout evidence across worker threads.
---

`sc-alloc-probe` supplies a test-only process ledger for requested layouts routed through its `Counting` global allocator. `sc-kernel` uses it only as a dev-dependency. The witness exercises a parallel disjoint Copy traversal. It does not certify production sort, scan, CSR, graph construction, Timer execution or production thread pools.

## Accounting boundary

The ledger has 8,192 fixed slots behind a standard mutex. Each slot records pointer, requested size and alignment, creation owner and phase, state and generation. Allocation reserves and charges a Pending slot before calling the system allocator. Free retains the Deallocating slot until the system free returns. Reallocation keeps the old layout and charges the complete new layout before the system call, even for an in-place result. Generations distinguish an address reused before a retiring free finishes. Failed allocation removes its pending charge and invalidates evidence. Unknown pointers, layout mismatch, arithmetic or generation overflow, full slots, reentry, poisoned synchronization, unfinished tickets and leaked task bytes also invalidate evidence.

The process must be isolated and quiescent at its measurement boundary. Fixtures are created before entry and destroyed after exit. No concurrent legacy `measure_peak` window may exist on any thread. Lexical nesting is rejected in both directions; another thread's preexisting legacy TLS window is outside automatic detection. Hooks contain no allocated event log, callback formatting or input-sized instrumentation. TLS tags and reentry flags are constant-initialized cells. Reentry sets an atomic invalid bit and bypasses the mutex. Poison recovery uses the existing state without formatting or panicking.

On the measured compiler and Apple target, the mutex uses a lazily initialized `OnceBox`. The probe locks and unlocks it before enabling hooks. Subsequent `get_or_init` reads its already initialized pointer; lock and unlock call pthread operations on that existing object. The Rust path allocates nothing, including under contention [@rust-mutex-pthread-layout] [@rust-oncebox-layout]. An eight-worker contention test observes exactly eight 137-byte allocations and a 1,096-byte peak with zero ending task bytes. OS synchronization internals are outside requested Rust allocation layouts.

## Source-audited runtime adapter

There are exactly three creation-owner classes: `TaskData`, `AuditedRayonRuntime` and `Unclassified`. The runtime class aggregates the named roots below. It does not categorize individual events among those roots. Deallocation uses the creation owner even on another thread or under another phase. Runtime tags are assertions justified by this adapter's source audit; arbitrary application callbacks cannot certify their own allocations by selecting a runtime tag.

| Permitted root | Ownership and lifetime |
| --- | --- |
| Rayon registry, worker metadata, sleep states and broadcast queues | `rayon-core` registry construction owns these objects. Spawned worker thread packets belong to the explicit worker lifecycle. The current-thread worker is retained in TLS [@rayon-runtime-113]. |
| Worker deque backing and injector blocks, including growth | The queues own current backing. Replaced backing can be retired through epoch reclamation [@crossbeam-deque-088]. |
| Epoch collector, participants, deferred bags and queue nodes | The default collector is process-rooted, participants are thread-local, and deferred destruction can outlive a pool handle [@crossbeam-epoch-0921] [@crossbeam-epoch-internal-0921]. |
| Fixed runtime initializer control vector | The adapter calls `pool.broadcast` with exactly one internal callback: `rayon::yield_now()`, returning unit. Its temporary vector holds only `StackJob` control records for that fixed initializer. It dies when the setup call returns. The returned `Vec<()>` has no backing. This narrow exclusion covers no caller-selected algorithm callback, application data or result vector [@rayon-broadcast-113]. |

The adapter selects 1, 2 or 8 total workers with `use_current_thread`. A custom spawn handler retains pre-reserved join handles and tags each spawned worker before `ThreadBuilder::run`. It explicitly selects 2 MiB worker stacks, matching the pinned standard library's published tier-1 default, and uses unnamed threads with no installed spawn hooks. The worker handle, packet, closure and initialization box belong to this worker lifecycle [@rust-thread-lifecycle-layout]. Its tag remains through the worker thread's TLS destructors, including epoch participant finalization. The startup handler and caller execute the fixed scheduler initialization under runtime phases. Broadcast injection touches every registry sleep-state mutex through the pinned wake path. Epoch participation is initialized through the scheduler's pop/steal path. All actual requests remain in the same ledger. There is no discarded cold window or warm-up subtraction [@rayon-runtime-113] [@rayon-broadcast-113] [@crossbeam-epoch-0921].

After initialization, both the caller and each root traversal closure enter Dispatch. Every disjoint range closure enters Copy before its visits or writes. Guard restoration returns stolen closures to their worker scheduler phase. Prepare owns the two task vectors. Drop destroys task backing, drops the pool handle and joins spawned workers. The current-thread worker's leaked registry reference and epoch-retained backing remain explicitly visible as runtime. Pool handle destruction alone is not a join or reclamation proof [@rayon-runtime-113]. Caller scheduler requests under Dispatch remain charged to task data. An unrecognized allocation, or any allocation attempt in Dispatch or Copy, blocks a clean witness.

## Concrete evidence

The measured configuration is rustc 1.99.0, commit `b940084d7eb6a299eb4bfeb8e34901bc051e7ac4`, `aarch64-apple-darwin`, normal test profile with default features, Rayon 1.12.0, rayon-core 1.13.0, crossbeam-deque 0.8.8, crossbeam-epoch 0.9.21 and crossbeam-utils 0.8.23. Dependency identities and source checksums are pinned in `Cargo.lock`. Replacement sources, different compiler/target/features and instrumentation configurations require their own source audit and measurements. These observations cannot be inherited as certification for another configuration.

The pinned standard library's thread handle stores `Arc<Inner, System>`. That explicitly selected allocator bypasses the global hook; its backing is a named worker-runtime exclusion outside numerical totals [@rust-thread-handle-layout]. The packet, startup closure and initialization box use the global allocator and are observed. The concrete traversal's task vectors use the global allocator; its Copy loop has no direct-System or custom-allocator path. Other algorithms need the same source check. Consequently the table reports observed runtime backing, not all runtime memory.

Each fresh child uses one continuous window for cold pool construction, preparation, two traversals and teardown. Each traversal copies 4,096 `u64` values in 16 disjoint ranges of 256. Independent expected cardinalities are 4,096 visits and 16 Copy entries after the first traversal, then 8,192 visits and 32 entries after reuse. Dispatch has two entries per traversal. Every visit checks its actual TLS phase. A scheduler may use fewer workers than configured; participation count is not an algorithm coverage proof.

| Total workers | Fixed initializer requests, bytes | Cold runtime live | First traversal runtime live | Reused runtime live | Runtime retained after teardown |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 168 | 12,520 | 12,520 | 12,520 | 12,520 |
| 2 | 272 | 19,776 | 19,824 | 19,824 | 20,296 |
| 8 | 944 | 63,632 | 63,824 | 63,824 | 67,128 |

These are observed requested bytes, not runtime ceilings; runtime scheduling and deferred reclamation can change these values. The initializer column records all RuntimeSetup requests during that fixed call, including its temporary control vector and registry synchronization backing. The aggregate does not claim event-level root identification. Every case has exactly 65,536 task peak bytes, two Prepare allocations, zero task bytes after teardown and zero allocation attempts in Dispatch and Copy. Runtime retention is reported without subtraction. No RSS, allocator padding, fragmentation, stack or OS-memory bound follows.

Worker scratch injection adds sixteen 73-byte Copy allocations per traversal. A parent result vector adds one 128-byte Dispatch allocation per traversal. Both fail the zero-attempt check independently of a conservative peak allowance. Omitting the range phase guard still records all 8,192 independent visits, but reports phase mismatch and zero Copy entries. Literal mutations of the clean case also fail these checks. Same-address and moved realloc tickets, allocator failure, address reuse, unknown pointers, empty nested windows, generation/counter overflow, reentry, poison and slot exhaustion have separate invalid-evidence tests.

The standard library mutex and existing Rayon runtime remain the maintained choices. No new production allocator, collection, runtime or dependency is introduced. Reconsider this witness boundary when a named runtime root changes, hooks allocate, source identities change, a computation phase allocates, or production execution uses a different pool configuration. A clean measured Copy traversal supplies evidence for the probe and this adapter only.
