---
title: View protocol
---

The view protocol is an application-specific wire format. It uses JSON [@rfc8259] for command payloads and defines types for requests and responses. JSON-RPC 2.0 specifies RPC objects and is transport independent [@json-rpc-2]; the frame codec checks that a JSON payload is an object and that its ID matches the frame, but does not validate a complete JSON-RPC envelope. It does not accept JSON-RPC batch arrays. The methods, identities, limits, binary framing and geometry records are SiliconCraft choices, not a standard GUI protocol.

`sc-view` provides the wire types, validation, frame codec and tile codec. It uses `serde` for typed serialization and `serde_json` for JSON parsing. These cover the present codec scope without an RPC framework. The codec is not a server or transport, and does not implement SSH or connect a GUI. JSON-RPC itself does not prescribe a transport.

## Frame and identity

The custom version 1 frame has a 24-byte header: `SCVW`, major and minor `u16` values, a kind byte, a zero flags byte, two zero reserved bytes, payload length `u32`, and request ID `u64`. Integers use little-endian byte order. Kind 1 carries JSON and kind 2 carries a tile. There is no compression. A nonzero request ID must appear in JSON as its canonical decimal string; ID zero omits the JSON ID. This restriction is narrower than JSON-RPC's ID types.

A view key combines a 16-byte session ID, design ID, generation, epoch and revision. Revision zero identifies a canonical view; a nonzero revision identifies a provisional view. An object reference pairs that complete key with a table kind and raw object ID. These fields scope identity; their structural ordering does not indicate freshness. In JSON the session is 32 lowercase hexadecimal characters.

The frame payload has a hard 8 MiB limit. Resolved configuration can set lower frame and JSON limits; defaults are 8 MiB and 1 MiB respectively. Omitted policy settings produce a note. The decoder checks advertised lengths before retaining payload. Batch decoding returns at most the configured per-client request limit and closes the decoder when that completed-frame bound is exceeded. Prefix consumption returns at most one frame per call. These codec bounds do not enforce a server's concurrent request count.

## Geometry tiles

A tile has a 64-byte header: the 44-byte view key, `u64` tile ID, one-byte level of detail, three zero bytes, `u32` record count and `u32` label-pool length. Level of detail is 0 through 3. Each custom 32-byte record has a one-byte kind, one-byte flags, `u16` layer tag, one-byte object kind, three zero bytes, `u32` object ID, four `i32` DBU coordinates and a `u32` auxiliary value. Kinds represent rectangles, logical segments, labels and density. Aggregate records have zero object kind and ID.

Labels refer to entry offsets in a shared pool of `u16`-length-prefixed UTF-8 strings. Density uses finite nonnegative IEEE 754 binary32, excluding negative zero. Decoders reject unknown tags, invalid flags or reserved bytes, inconsistent lengths and trailing data. Configured limits bound the frame, record count, label pool and individual strings; the protocol caps records at 65,536 and strings at 4,096 bytes.

The fixed layout makes the fields, bounds and canonical checks explicit. It is not a general serialization format. No comparison benchmark establishes a performance advantage over schema-based serialization. A schema-based format would be reconsidered if interoperability or versioning needs outweigh this layout; it must also meet the size-bound and canonical-output requirements. The choice does not rule out an RPC framework or another binary format for a different scope.

## Database changes

The database journal exposes the applied boundary and redo tail. The app can page labels, commit epochs and applied state without exposing historical snapshots. Dirty sets carry changed IDs and invalidation flags. Instance changes include a conservative rectangle covering the old and new placed bounds. Unknown bounds and floorplan constructs without a known extent require full placement invalidation. Change-log gaps, database changes and generation changes require a full rebuild.

## Snapshot publication

The app catalog accepts an immutable database handle only after reserving a handoff slot, an anchor and the database's cached retained-size bound. It charges the core and library in full for each view, including shared data, plus the published wrapper and fixed catalog bookkeeping. This counts requested allocation layouts, not allocator metadata or process RSS. One fixed worker is service runtime baseline; its thread bootstrap, runtime and OS stack are outside this retained-view budget. The database's own reference is baseline. An unavailable accounting certificate, overflow, an oversized baseline, exhausted credit or a full handoff refuses capture and makes latest unavailable. The caller can retry the current accepted database to resynchronize. Publication does not change the database or its history.

The caller supplies session and checked design identities; keys include generation, epoch and canonical revision zero. A changed session or design invalidates leases, including when an epoch is reused. Same-design leases keep their exact old views. One lease per client and the global limit use the resolved limits; renewal moves the idle deadline, and expiry, release or disconnect prevents subsequent access. Externally held views remain valid and charged until reclaimed. Snapshot access is restricted to app-internal queries, which must not let cloned backing escape the charged view.

The producer checks fixed preallocated slots with `try_lock`, which does not wait [@rust-mutex], and never takes the catalog lock. A worker installs current candidates and reclaims views. It retains an anchor until `Arc::get_mut` proves that no other strong or weak references remain, then uses `Arc::try_unwrap` to take and destroy the view [@rust-arc]. This also keeps the wrapper allocation charged while weak references exist. Shutdown is asynchronous and the worker may remain alive while a caller retains a view. Slot and anchor capacities and the worker polling interval are explicit construction settings; the byte and lease limits come from resolved protocol limits. This mechanism is independent of session integration or transport.

The bounded `crossbeam-channel` crate is maintained, offers nonblocking bounded sends, and its 0.5.17 release is MIT or Apache-2.0 licensed [@crossbeam-channel]. A channel alone returns an owned value when a send fails and therefore does not guarantee worker-side destruction. Fixed slots using standard synchronization provide the required ownership boundary without adding a dependency. Reconsider this choice if a maintained abstraction provides a pre-reserved slot with the same destruction and accounting guarantees.

The accounting model is restricted to the database's audited compiler and targets. For that Rust version, Linux synchronization uses inline futex primitives; on Apple, each mutex and condition variable lazily allocates one boxed platform object [@rust-sync-layout]. Startup reserves the padded `libc` pthread layouts for all slot mutexes, the catalog mutex and the condition variable, then initializes them before exposing the producer. The `libc` crate supplies target ABI types; version 0.2.191 was released on 16 October 2026 and is MIT or Apache-2.0 licensed [@rust-libc]. The producer does not perform those lazy allocations. This choice must be rechecked when the compiler, target or synchronization implementation changes.
