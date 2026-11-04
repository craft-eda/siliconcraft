---
title: Snapshot retained-size accounting
description: Bounded accounting for allocations held by a design snapshot.
---

`Snapshot::retained_size` and `Design::retained_size` walk owned storage with a caller-supplied visit allowance. They return separate core and library byte totals, or an error on arithmetic overflow, exhausted work, or an extension that cannot account for its storage. The walk belongs on a worker, not the engine publication thread. It does not serialize or change the design.

The totals count the inline snapshot or design, each column's directory and chunk vector capacities and their `Arc` allocations, name string allocations, the constraints and all nested vector and string capacities, and the library set and its nested library, function, timing table and fit allocations. Every shared allocation is charged in full for each reference, including references held by separate snapshots. Allocator metadata, allocation rounding and fragmentation, thread stacks, runtime state and operating system memory are excluded; these totals are retained application allocation sizes, not process RSS. Checkpoint loading uses a temporary mapping and copies columns into owned chunks; library loading reads and decodes owned values. Neither retains a mapping in the resulting design.

The accounting uses the existing containers rather than another dependency: vector capacities expose their requested storage directly, and domain-specific traversal is required for nested ownership and the work limit. The pinned Rust standard library's `Arc` allocation contains two atomic counters followed by the value, with layout padding [@rust-arc-layout]. The extension map is charged conservatively: the pinned B-tree node has eleven key and value slots and up to twelve child pointers [@rust-btree-layout]. The walk charges one full internal node per entry plus one root, covering an empty retained root as well. Each non-root node has at least one entry, so this is an upper bound on node count. These layouts are not stable standard-library API guarantees. A build-time compiler identity and target check enables accounting only for the verified compiler commit and supported targets. Other identities refuse accounting until their layouts are checked and the guard is updated.

Extensions implement an object-safe accounting method. Its default refuses and names the extension. RTL charges its columns and pooled strings. Word and word.golden also charge the intern map, shared module operation lists and nested port vectors. Bit charges its columns, intern and port maps, module-count vector and nested module row lists. The power-grid extension charges the capacities of its supplies, patterns, strategies and built records, including nested strings and vectors; its accounting is in [power-grid data](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-floorplan/src/pdn/data.rs). Shared strings and graphs are charged for every retained reference. Serialized section lengths do not establish retained allocation size.

[Accepted command recovery](/design/platform/command-recovery/) saves current and complete history certificates with their accounting allowance. In-place recovery recomputes the bound using all live names, including rejected allocations; replacement recovery reconstructs accepted names under a fresh source. The command checkpoint's journal and certificate clones are ordinary engine-owned allocations outside the snapshot view budget. Their measured cost is recorded on that page.

`Db::view_bound` reports the checked bound for its current immutable snapshot handle. A caller reserves the returned core and library totals before calling `Db::capture_view`, with no intervening database mutation. Capture clones the existing `Arc` without allocation or access to the source lock. The core bound includes the snapshot's `Arc` allocation. Unknown bounds and unsupported extensions refuse admission without changing database operations.

Each column maintains a conservative bound for its inline directory and chunk backing, including capacities. Mutation checks only the affected directory path; truncation may leave a conservative surplus. The database tracks name string allocations as it interns them. Fixed schema columns are summed at publication. The database starts with view accounting unconfigured, including after checkpoint load. A caller enables it by calling `Db::configure_view_accounting` with a visit allowance; that call certifies the current nested values. Each later constraint, library or extension certification gets that allowance independently at its ownership boundary. Replacing or retagging an extension certifies the new value; removing it removes its certificate. Exhaustion marks the bound unavailable; it does not reject the engine mutation. Reconfiguration certifies the current values with the new allowance. History versions retain their certificates and are recertified at undo or redo if their allowance differs from the current setting. Via rectangle slices have their own checked certificate. Appending definitions adds only new rows, including any tombstone padding, and preserves the total visit allowance. Compaction recertifies the compacted via slices and carries the other unchanged nested certificates. The full traversal remains an independent reference and is not used on capture or publication.

The append work test uses 32 and 128 existing via definitions. Adding one definition visits one new rectangle owner; undo and redo reuse the certificate without visiting owners. These are deterministic accounting work counts, not elapsed time. Changes to via storage ownership or row identity require rechecking the certificate.

An extension must explicitly opt in to cached accounting. Its retained allocations must stay unchanged for the lifetime of the shared value, including through shared references; changes create a replacement through `Txn::set_extension`. The default refuses, so an extension with interior mutability is not admitted merely because it can be walked. RTL, Word, Bit and the power-grid extension opt in; their retained storage stays immutable for each shared value. The certificate is a checked bound over the same verified container layouts as the full walk. A compiler or container layout change requires rechecking the guard and these bounds.

## Fresh container layouts

Session publication retains an equality-only `DbSourceIdentity` using the existing standard-library weak pointer. The public ownership guarantee allows the stored Snapshot and nested Design to drop while the weak token keeps the source allocation alive; weak pointer equality then distinguishes replacement without allocator reuse [@rust-weak]. The token exposes no read, upgrade, snapshot or raw address. Its checked retained layout is the entire padded `Arc<RwLock<Snapshot>>` allocation, including counters and inline storage, using the pinned source [@rust-arc-layout]. This layout is not a stable Rust ABI guarantee. Metadata-enabled catalog startup charges two source root layouts for old/new token overlap. Design keys use a separate checked session-local counter.

Frozen metadata startup reserves exactly one complete buffer per anchor. Its fixed baseline includes each fresh entry-vector layout, the H*B byte-vector layout, the fixed pool-slot vector, added mutex backing, the enlarged Shared and candidate layouts, and the two source root layouts. Each published wrapper is charged with its snapshot before capture. Configuration is inline and has no nested allocation. Actual one-reserve capacities are checked against the admitted layouts. Buffers remain charged while free, queued, published, leased or held externally. Worker reclamation returns them only after the existing strong/weak uniqueness gate. At shutdown the worker destroys all buffer backing before reporting completion; fixed credit can remain conservatively charged until Shared destruction. No producer refusal captures or destroys a heavy candidate. The layout and allocator tests measure label backing separately and check the exact additional baseline, so omission of the label pool or token overlap cannot hide in general budget slack. Recheck this representation when the compiler, synchronization layout or metadata ownership changes.

`fresh_vec_layout` checks the requested array layout for a fresh exact reservation. Admitted packed-library, borrowed prepared-netlist, paired input and borrowed graph-index construction use it. `fresh_hash_map_layout` applies only to an empty standard-library `HashMap` reserved once, with no deletion, shrink, clone or later growth; the graph-index prefix needs no map. It does not cover arbitrary retained map walks. The compiler commit is `b940084d7eb6a299eb4bfeb8e34901bc051e7ac4`; supported targets are `aarch64-apple-darwin`, `aarch64-unknown-linux-gnu` and `x86_64-unknown-linux-gnu`. Other compiler/target identities and Miri refuse before reservation.

The pinned standard library selects hashbrown 0.17.1 with default features disabled and `rustc-dep-of-std` enabled [@rust-std-hashbrown]. Its map layout selects bucket tiers, pads payload to the control alignment, and appends one control byte per bucket plus one extra control group [@hashbrown-017-layout]. Control groups on the supported targets are 8 or 16 bytes [@hashbrown-017-groups]. The helper takes the maximum requested size and alignment over both source configurations, including their different small-item minimum tiers. This is a conservative union: application target features do not identify the features used to build the installed standard library. Nonempty reservation has a different growth and overlap policy and is outside this helper's contract.

Default map seeding caches two integers in native thread-local storage [@rust-random-state]. The no-Drop lazy storage is inline and registers no destructor [@rust-native-tls]. The Apple seed wrapper calls its platform random function directly [@rust-apple-random]. Linux uses a stack buffer with `getrandom` or a static file descriptor for `/dev/urandom` [@rust-linux-random]; that 12-byte path takes the stack conversion branch below the 384-byte threshold [@rust-short-path]. These successful paths add no Rust-owned heap buffer. Platform random failures can panic. Runtime TLS/OS internals and the unwinder remain runtime state under the exclusions above.

On `aarch64-apple-darwin`, separate processes measured their first main-thread `RandomState` creation with zero requested heap bytes. Fresh reserves of the packed table map, fit map and hierarchy boundary-port map measured the following requested sizes; insertion through the reserved entry bound added no allocation. The boundary map uses `(ModuleId, u32, i32)` keys and `u32` values and is measured independently of the pointer-key fit map. Each measurement dropped all owners inside the window, was valid, and ended with zero live bytes. These are current-target observations, not Linux runtime measurements.

| Reserved entries | Table map bytes | Fit map bytes | Boundary map bytes |
|---|---|---|---|
| 0 | 0 | 0 | 0 |
| 1, 3 | 620 | 76 | 76 |
| 4, 7 | 1232 | 144 | 144 |
| 8, 14 | 2456 | 280 | 280 |
| 15, 16, 28 | 4904 | 552 | 552 |
| 29, 56 | 9800 | 1096 | 1096 |
| 57, 112 | 19592 | 2184 | 2184 |
| 113 | 39176 | 4360 | 4360 |
| 896 | 156680 | 17416 | 17416 |
| 897 | 313352 | 34824 | 34824 |

The paired input's concrete outer map is `HashMap<LibCellId, HashMap<&str, (u16, PinDirection)>>`; its inner map borrows pin-name strings. A separate cold main-thread process measured zero heap bytes for first `RandomState` creation. Fresh reserve, insert-to-bound and drop measurements for both concrete layouts are:

| Entries | Master map bytes | Pin-name map bytes |
|---|---|---|
| 0 | 0 | 0 |
| 1, 3 | 236 | 108 |
| 4, 7 | 464 | 208 |
| 8, 14 | 920 | 408 |
| 15, 16, 28 | 1832 | 808 |
| 29, 56 | 3656 | 1608 |
| 57, 112 | 7304 | 3208 |
| 113 | 14600 | 6408 |
| 896 | 58376 | 25608 |
| 897 | 116744 | 51208 |

Every probe is valid and ends with zero live bytes. Inserts add no allocation. Concrete input-vector records at the same counts reserve their exact array layouts. These are `aarch64-apple-darwin` measurements on the pinned compiler. The supported Linux implementations have source evidence, not runtime measurements here.

The graph-index prefix uses `SrcPin`, `u32` and `(u32, (u16, u32))` vectors. On the pinned compiler and current Apple target, separate exact-reserve windows at the same counts measured 4N, 4N and 12N requested bytes respectively, including tuple padding. Every window is valid and ends with zero live bytes. The [timing graph](/design/timing/timing-graph/) records complete prefix peaks and late diagnostic overlap; its paired input and upstream backing remain separately charged through receiver-bound borrows.

The layout gate and these measurements must be revisited when the compiler, standard-library dependency/configuration, control-group policy or packed/hierarchy/input/graph-index record ownership changes. Requested sizes do not measure allocator rounding, fragmentation or RSS.
