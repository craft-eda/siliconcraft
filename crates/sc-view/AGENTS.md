# sc-view

## Purpose

Layer 2. Owns bounded wire types, local byte relay, process transport and the asynchronous local checkpoint client.

## Invariants

- No database access, query algorithms, registry implementation or UI.
- Remote transport uses literal local argv. The SSH remote command quotes every word for the remote POSIX shell.
- Relay storage is fixed; socket EOF never waits for a blocked input reader.
- Session IDs use exactly 32 lowercase hexadecimal characters.
- Object IDs are scoped by a complete view key. Key ordering is structural, never freshness.
- Wire structs reject unknown fields; request validation reports typed `InvalidParams` errors.
- JSON command payloads are validated by the registry downstream.
- Missing configuration policy values produce one explicit note. Query limits are required.
- Ordinary client calls and drop never perform process, filesystem or transport descriptor I/O, wait for replies, or join workers. Connection setup creates one bounded nonblocking local notification pair; ordinary calls may send a coalescible one-byte notification without waiting. Full buffers and failed notifications retain the worker's existing timed polling fallback. One Unix worker owns spawn, transport I/O and child reaping. An explicit completion handle may be joined only by a background owner or after its UI event loop has returned.
- Strict JSON 1.10 client responses use the expected request family; fixed framing remains 1.0. Property pages require exact full ObjectGeometry on every continuation. History uses a closed label/epoch/applied page, exact request key/count, bounded text and consistent pagination, with an applied prefix within each page. Its typed owner uses the existing 16P+4096 admission. Tile metadata and binary geometry escape only as one correlated pair. Command reports require canonical final metrics and retain admitted frame bytes and fixed ranges, as do registry descriptions and observation pages; explicit decoding returns caller-owned trees. Metric validation streams fixed row witnesses and discards text; raw_metrics borrows the validated array. Reply handles preserve byte credit through actual last-owner drop. Observation validation streams fixed text witnesses and borrowed records; it does not build a diagnostic or record tree.
- Releasing a completed response removes only that request's cache ownership. Pending guards and caller-held reply credit remain unchanged.
- View changes suppress display-scoped queries. Session status, observations, registry discovery, cancellation and command terminal delivery survive display changes. Observations match exact session/after/limit, need no lease and cannot promote geometry. Query deadlines and cancellation never become engine cancellation; command cancellation uses its own method and returns the real eventual outcome.
- Client submission borrows requests. Queues retain prepaid framed bytes and fixed-size expectations, plus one separately prepaid exact command ID for registry descriptions. Decoder handoff reserves independent identity credit while the queued wire/identity credit remains live. Caller-owned String, Vec and opaque JSON map backing never enter retained client state.
- Caller reservations share the client byte ledger. Fixed completion backing moves into single-use command preparation without duplicate credit. Typed worker encoding seals only validated fields; final submission rechecks the exact connection, display generation and lease before ordinary Engine admission. Both completion and final frame backing are prepaid during overlap. Temporary caller-owned parser/schema/clap/Value/help/error heaps are outside this retained-backing certificate and must die before completion; this seam creates no parser or worker and promises neither a parser peak bound nor preemption.
- Asynchronous failures are immutable charged handles, including disconnection. The shared wire error DTO carries no client accounting fields.
- Display generations and connection identities never repeat. Full-key equality alone cannot validate a reply. The client has exactly two physical lease records, including acquisition and retirement, and honors smaller negotiated policy. Frozen readers keep one renewed lease; expiry is explicit and never rebinds to latest.
- Stage, scoped submission, promotion and abandonment validate connection, view generation, LeaseId and full key. Only a correlated acquired reply installs caller authority. Two fixed caller mirrors and incarnation-bound atomic validity/retirement signals keep legacy begin_view nonblocking even while worker state is locked. No metadata construction grants ownership.
- Candidate staging preserves displayed queries. Promotion and abandonment invalidate only their exact view. Local expiry never refunds a remote owner; slot reuse requires targeted confirmed disposal or disconnect. Late lease replies cannot mutate a reused slot.
- Ordinary admission, speculative tiles, response queues and cancellation are bounded. Cancellation records local suppression even with a full ordinary queue.
- One non-Retired renewal runs globally. Each retained renewal keeps exact per-lease occupancy, decoder correlation, byte credit and ordinary admission until its terminal reply. Another lease renews only when ordinary capacity permits. Transient renewal/release refusal preserves ownership and honors the existing bounded retry policy. Only cancellation uses the reserved control lane.
