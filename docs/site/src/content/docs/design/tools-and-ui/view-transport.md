---
title: View transport
description: Checkpoint serving, local discovery and SSH relay.
---

CLI checkpoint serving loads a copied checkpoint through the application section registry, including Bit, RTL and Word extensions, and starts one persistent checked Session. Checkpoint diagnostics retain their registered codes and details. Db, facts and input hash come from the same verified reader. The fresh dedicated store saves an owned `session_input.initial` before exact provenance is recorded. Nonhermetic build/worker identity mismatch retains the shared loader's `APP0603` note; a failed bootstrap publishes no discovery readiness. The Session supplies the publication, server and discovery identity. A caller can resolve a stored step or alias with `store::resolve_step` before serving it.

`sc serve --run DISCOVERY -- CHECKPOINT` permits checked registered Query commands in a temporary command store. Query exports preserve their requested filesystem destinations. `--live --command-run WORK` explicitly claims a fresh RunDir and enables Mutation commands there. Either flag without the other is refused. Both modes preserve the source checkpoint. `--history-commands` overrides the shared 200 accepted-command policy; retained record bytes use resolved `json_bytes`. `APP1107` reports both values. The explicit no-writer library constructor remains available for query-only callers.

The serving handle retains the worker and publication lifetime. Drop requests shutdown. `join` stops admission, abandons unstarted commands, cooperatively cancels running work, waits for its accepted/recovered boundary, joins service threads and removes owned discovery files. The command store survives until writer completion. Joining runs outside a producer path. The application supplies explicit protocol limits, publication capacities, polling interval, cancellation slots and accounting work bound. The native GUI opens explicit persistent local live services, runs discovered registry Console lines through the sealed preparation seam, and follows accepted canonical state with pause and scoped handover.

The application's command policy selects a 10 ms poll interval, one cancellation slot, two publication handoff slots, four anchors and 100,000 accounting visits. `ServeConfig::resolve` reports these selected values and each omitted protocol limit. CLI `--poll-ms` and `--cancel-requests` override their values; `--limits` reads bounded JSON overrides through `LimitConfig`. Zero values and inconsistent limits fail. These settings are application policy, not checkpoint defaults.

The nonblocking server scheduler completes a bounded pass over all clients. Each client has one output-write quantum and the existing bounded header/payload reads [@rust-unixstream]. Any positive socket read or write prompts another full pass immediately, after releasing the shared scheduler mutex so workers and connection admission can acquire it. Progress survives a later `WouldBlock` in the same quantum. When a pass transfers no bytes, existing rustix polling waits for input on captured clients and output only on clients with pending output [@rustix-115]. The configured interval bounds retries for deadlines, tickets and clients omitted because their mutex was busy. No shared or client mutex is held during polling. Pending output does not itself count as progress. Encoded output and its full credit remain owned through partial writes until the final byte or disconnect; query deadlines still end at encoded-output readiness.

Each Client owns its original socket; polling borrows it through a captured Arc rather than duplicating its descriptor [@rust-arc]. Startup reserves the fresh exact-capacity layouts for at most N snapshot entries and N+1 poll descriptors before backing allocation [@rust-vec-layout]. The descriptor vector drops before its snapshot owners. On the measured 64-bit Apple target, entries occupy 16 bytes and descriptors 8 bytes: simultaneous scratch peaks are 32, 56 and 200 requested bytes at N=1, 2 and 8, with zero live bytes after each wait. Snapshot and worker owners retain client credit through disconnect until the actual final owner drops. These requested-allocation charges exclude kernel socket buffers and runtime stacks.

Request input admission distinguishes a competing byte-counter update from an insufficient budget. On contention the scheduler keeps the validated header inline and makes one new reservation attempt on a later full-client pass. It allocates the payload only after admission; actual insufficient credit returns a resource error and closes the connection. An unread payload makes the socket readable, and the existing poll timeout also retries an empty payload. The producer retains its single-attempt nonblocking claim. This keeps each pass bounded and avoids disconnecting a client solely because another worker changed the counter. In a native overview-wheel run targeting 100 bursts on the Ibex checkpoint, with a 65,536-record cap and two query workers, a failed 6,808-byte claim was followed by 293,582,919 available bytes; that later reading alone does not exclude an intervening release. Reconsider the retry policy if measured sustained contention prevents scheduler progress.

Each connection prepays shared-view credit for normal failure frames separately from the cancellation-control allowance. The per-frame bound is `12 * string_bytes + 2048 + HEADER_BYTES`: the bounded message appears twice and each byte can expand to six JSON bytes. The connection reserves this bound for each of its `requests_per_client + 1` normal output entries. Every normal failure frame must fit the per-frame bound and still counts against the existing normal byte and entry caps; control failures use their existing allowance. The output claim retains the connection budget and its prepaid credit until the last held output is destroyed, including after disconnect. At the default limits, the bound is 51,224 bytes per frame and 461,016 bytes per connection. The extra reservation can refuse a connection under a tighter shared budget; it does not increase either configured cap. Normal success output still reserves shared credit when encoded.

In the same Ibex overview-wheel workload, a cancellation failure's 210-byte output lost the shared counter CAS while the per-client output count and bytes were both zero; a subsequent terminal failure closed the connection. Prepayment avoids a shared-counter claim for that failure output. Reconsider this allowance if measured startup pressure outweighs reliable failure delivery, or if the failure envelope changes beyond the checked frame bound.

A fixed nonblocking UnixStream pair supplies two wake descriptors. Its reader performs one bounded 8 KiB stack-buffer drain before the state snapshot. Attachment, asynchronous publication and the first shutdown write one byte after releasing their guards. A full wake buffer coalesces notifications because the state remains durable; interruption falls back to the unchanged timeout. A publication after capture retains its wake byte. Scheduler worker notifications use the existing condition variable without writing the wake socket, so a scheduler cannot wake itself indefinitely. Poll interruption returns to a full pass. EOF, permanent wake failure, invalid descriptors and fatal poll errors close admission and request cancellation. Cleanup uses the bounded condition-variable wait rather than polling failed descriptors. Join first joins every service thread, then returns the static Unavailable message `view readiness failed`; a thread panic retains its Internal error priority. Partial thread startup requests shutdown and wakes a started poll before joining it.

Controlled socket tests fill a stream until writes would block, check exact credit retention, then drain it through positive partial writes and compare every received byte. Fragmented input checks progress across incomplete headers and payloads. A two-client full pass writes one frame for each client before another pass; a productive first client followed by a blocked second client still prompts continuation. A joined waiting worker acquires shared state during idle handoff; productive handoff leaves that mutex immediately acquirable. Readiness tests exercise actual OUT after a blocked socket is drained, input and output interest masks, contended-client retry, attachment and shutdown on both sides of capture, asynchronous completion after capture, saturated wakes, typed fatal cleanup and final-owner refunds. Mutation checks reject omitted OUT, OUT on an empty client, scheduler self-wake and draining after capture. These are deterministic progress and ownership checks; unchanged real-source readiness and native transport qualification remain separate evidence.

## Discovery ownership

Discovery schema 1 is a JSON object with exactly `schema`, `protocol`, `session`, `socket` and `pid`. Application protocol is `{"major":1,"minor":6}`; fixed framing remains 1.0. Session is the protocol's 32 lowercase hexadecimal identity. Socket is exactly the relative string `session.sock`. PID explains a session to a person and supplies no liveness or ownership authority. Reads stop at 4,097 bytes and reject records above the 4,096-byte cap. Unknown fields, versions and socket paths fail explicitly.

## Session observations

An admitted command Session advertises `capabilities.observations`; a library server without a writer advertises false. `observations_query` requires the exact session, `after` cursor and positive `limit`. It uses the normal queued query workers, deadline, cancellation and output admission. It has no lease, display-generation or geometry promotion authority. Every other queued query retains its lease ownership and catalog checks. Display changes and paused inspection do not suppress observation pages or command terminals.

The page captures current state and a completed attempted-offer watermark. It covers a closed prefix `(after,through]` with whole records and synthetic `gap` intervals; the next cursor is `through`. Refusal consumes a sequence. Metadata comes from the same copied records at or below the captured watermark. If newer offers evict that entire cut, the page reports an empty retained window and a gap through that watermark. `more` is exactly `through < last_sequence`. Stream exhaustion seals observations without changing command execution or inventing a count of later unnumbered loss.

Progress and step-state records carry the actual Session authority key at offer time when one is available. Diagnostic and gap records have `view:null`. Historical record keys can differ from the newer current summary; they must belong to the same session and be canonical identities. A record key grants no inspection lease or geometry promotion authority and is never copied from a request or displayed view.

The server admits fixed copied record backing separately from retained lane credit, then serializes borrowed records after all capture locks are released. JSON/frame limits shorten only by complete records; a summary and next record that cannot fit return resource exhaustion without advancing the cursor. The client expectation stores session/after/limit. Its validator streams fixed text witnesses and borrowed raw records, validates identities, severity dispositions, gaps and caps, and retains the admitted original frame in `RawObservationPage`. Explicit `decode` creates caller-owned trees. Cache removal and disconnect do not refund caller-held raw owners.

Safe diagnostics contain only whole code, registered declared severity, reviewed static summary, explicit truncation and origin-aware identity. Root `Env::emit` has a preview; policy processing emits one final receipt, including suppression. Imported/appended and boundary diagnostics can be final-only. No original message, location, payload, fixit, argument or user StepPath enters this lane. The complete command terminal retains those original fields. Observation labels use a static registered command ID and generated `.s<attempt>` suffix, or `step.s<attempt>` before descriptor resolution; they are display text with no reverse mapping to command authority. This lane carries no metrics or file projection.

The run directory belongs to the effective user and has no group or other write permission. Final run-directory symlinks, symlink session files, foreign owners and nonregular or multiply linked metadata files are refused. Discovery, socket and the persistent `session.lock` have mode 0600. A file lock, rather than PID reuse, determines server ownership. The lock file remains in place after shutdown so another process cannot acquire a new inode while an old owner still holds its lock [@rust-file-lock].

The server acquires the lock before examining stale state. An existing live socket is a conflict even without a cooperating server lock. Only a same-owner socket that refuses connection is treated as stale. It is removed under the lock. Socket creation takes place inside a private 0700 staging directory; mode 0600 is set before an atomic exclusive rename publishes it. The rename refuses a destination that appeared meanwhile [@rustix-rename]. Discovery is written and synchronized to a private temporary file, then atomically replaced relative to the held directory descriptor. Directory identity is rechecked at publication and cleanup boundaries. Cleanup compares device and inode and preserves replacement files. These rules assume cooperating same-user servers honor the persistent lock; they do not create a boundary against another process with the same user's full filesystem authority.

Discovery connects to the owner-checked socket, checks that its lock is held and verifies a framed hello against the recorded session. Stale state and session mismatch are reported and left untouched by readers. A probe uses a separate connection and consumes none of a subsequent client's request IDs. The proxy verifies the actual client hello on its actual connection, preserving its frame and request ID. It validates the reply before forwarding a successful hello. Framed error replies before hello retain their exact request or null IDs and remain recoverable: the client can send a later valid hello. ID-less notifications are never rewritten into null-ID errors.

The bootstrap hello has a five-second socket read/write timeout and the wire library's default 1 MiB JSON and 8 MiB frame caps. Incoming payload storage grows only as bytes arrive, using an 8 KiB read buffer; an advertised count followed by EOF cannot reserve that count. After a successful hello, the proxy relays bytes with two fixed 8 KiB buffers. Socket EOF ends the relay even when input remains open, including while waiting for any part of the client hello; no blocked reader thread must be joined. EOF on input half-closes socket output. Descriptor polling requires unbuffered descriptor reads. The CLI duplicates stdin into a `File` so standard input's userspace buffer cannot hide prefetched bytes from polling. Protocol bytes use stdout; service diagnostics and child diagnostics use stderr.

## Local checkpoint client

Command-capable attachment additionally verifies peer effective UID against process effective UID before connection allocation. Linux uses safe rustix `socket_peercred`; Apple/BSD uses safe `nix::unistd::getpeereid` [@rustix-peercred] [@apple-getpeereid] [@nix-getpeereid]. The target-only nix 0.31.3 dependency selects only socket and user features. Its MIT licence passes the repository's allowlist, and its release metadata records 11 May 2026 [@nix-0313]. Its maintained safe AsFd adapter supplies the platform API absent from rustix's Linux-specific peer credential function. Unsupported command targets fail closed. Reconsider this dependency if rustix supplies that safe supported-target API, or maintenance, licensing or target support changes. Discovery metadata and client-asserted identity never substitute for peer credentials.

`Client::connect_local` takes an explicit executable, run directory and resolved limits. It creates a nonblocking local notification pair and schedules one Unix transport worker. That worker starts the literal argv `executable`, `rpc-proxy`, `--`, `run`; stderr is inherited separately from protocol stdout. Calls and drop do not access the filesystem or process, perform transport I/O, wait for replies or join workers. Queue release, cancellation, event draining and shutdown may send a one-byte nonblocking notification; the worker polls its receiver alongside the transport descriptors. A full notification buffer already makes the receiver readable. A failed notification leaves the explicit `refresh_ms`, capped by `query_soft_deadline_ms`, as the timed fallback. The standard Unix datagram pair works with the existing rustix poll without a separate reactor [@rust-unixdatagram] [@rustix-115]. The fixed pair is included in client bookkeeping; the queue guard is stack-only, and notification bytes carry no requests. The worker uses the existing incremental frame decoder. Dropping the client requests shutdown; the worker closes pipes, terminates and reaps its child.

`Client::take_shutdown` transfers the worker's unique completion handle once,
without I/O or waiting. Its owner calls `ClientShutdown::finish` on a background
owner thread or after its event loop, including on unwind. `finish` signals stop
and joins the worker; it reports a worker panic, and reaping errors go to stderr.
Client and handle drop remain nonblocking. The native server owner retains this
handle so completion of that server owner also includes proxy cleanup. Standard
`JoinHandle` supplies this ownership without another dependency [@rust-join-handle].

The existing `polling` crate also offers a notifier, but its poller owns event
registration and would replace the current transport loop [@polling-poller].
The standard datagram pair keeps the current safe rustix polling path and adds
no crate. Reconsider this choice if supported platforms or the transport loop
change, or a measured workload shows that bounded notification traffic is too
costly.

A Mac M1 regression sets the fallback interval to two seconds, waits for the
worker to enter its idle poll, then submits a status request. With notifications
disabled, the request misses the 500 ms delivery bound; with notifications
enabled, the complete witness takes 14 ms. A single 1200 by 720 native Ibex
probe observes the first `Session::ready` transition at 2.725 seconds, compared
with 23.623 seconds for the same probe without command notifications. Both use
the default limits and checkpoint SHA-256
`66c5cfa83e5ac5994466303c01eb666cfaddb49fc29cd651991f8c78ce62658c`.
This transition measures initial readiness, not complete geometry, frame rate
or repeated-run performance.

The first typed response is hello with request ID one. Ordinary queries are refused until the caller polls a successful handshake. Resolved caller limits are restricted by the server's advertised limits. `submit` and `prefetch` borrow requests. The caller keeps its string, vector and opaque JSON map backing; the client retains only prepaid framed bytes and a fixed-size response expectation. Serialization storage and temporary overlap are admitted before allocation. Object-valued command parameters keep their exact wire representation. Requests have canonical JSON-RPC envelopes and increasing nonzero decimal-string IDs. Ordinary queue insertion and ID allocation share a short lock acquired only with `try_lock` on the caller. Cancellation immediately records local suppression in an atomic flag; one reserved control request uses its own byte allowance and is serialized after every older ordinary request.

Response decoding selects the expected typed family from the outstanding request. It rejects duplicate or unknown envelope fields, malformed or unknown IDs, unexpected success families and key mismatches. A tile reply owns both its validated metadata and binary geometry. Neither half becomes displayable or cacheable alone. The decoder checks matching request, full key, tile ID, level of detail, requested layers and record limit. EOF between the halves is a parse error. Typed errors retain their code, kind, message, session, key and retry data, including a null-ID failure before hello.

`negotiated_limits` exposes the actual post-hello minima. `reserve_caller_bytes`
and `reserve_caller_buffer` admit declared retained caller backing through that
same client ledger, before allocation. The fixed initialized completion buffer
can hold text without a command binding. It moves into `command_preparation`
without another allocation or reservation, and `into_buffer` returns the same
backing. Preparation captures the exact client, connection, displayed generation,
lease and full key. Its consuming worker-side `encode` validates the production
`CommandRequest`, requires empty knob overrides, counts encoded bytes and checks
the maximum-width request-ID envelope before writing into fixed storage. Shared
production field serialization and envelope framing preserve typed wire bytes.

`submit_prepared_command` checks that original binding and lease again, plus
handshake readiness, negotiated limits and ordinary queue/in-flight capacity.
It admits the exact final frame backing and the worker's credit-owner Arc layout
while completion backing is still alive. Existing client bookkeeping covers
queue, pending, flight and cancellation synchronization storage. Inline move-only
wrappers add no heap allocation; byte backing stays charged once through its
representation transfers. Standard fixed slice backing, Vec and Arc meet this
ownership boundary without another dependency [@rust-vec-layout] [@rust-arc].
The layout basis is Nix-pinned Rust 1.99.0, commit
`b940084d7eb6a299eb4bfeb8e34901bc051e7ac4`. Its `ArcInner<T>` has C field order,
minimum alignment two, two atomic usize counters and T; `Arc::new` boxes this
inner [@rust-arc-layout]. `Box::new` passes the full type layout to Global, whose
runtime allocation passes its size and alignment to the allocator shim
[@rust-box-layout] [@rust-global-alloc-layout]. The focused test independently
lays out that source-defined inner and checks final admission against it: on
aarch64-apple-darwin, Credit is 16 bytes/alignment eight, its offset is 16 and the
inner is 32 bytes/alignment eight, including all padding. This bounds requested
allocation layout; allocator bookkeeping, size classes and RSS are outside it.
This is a pinned implementation basis, not a stable Arc ABI. A Rust standard
library revision, target atomic layout or Arc allocation-path change requires
rechecking that basis, the source mirror and reservation together.
Submission copies at most the negotiated JSON/frame minimum plus bounded frame
and envelope bytes, uses no parameter tree or I/O, and acquires a request ID only
on successful ordinary enqueue. Busy and stale outcomes never retry. Engine
scope preserves the real terminal response through later display changes. The
server remains authoritative for engine readiness.

This certificate covers declared retained backing, not process RSS or arbitrary
temporary caller-owned parsing heaps. Schema decoding, clap construction,
parameter Values and formatted help/errors remain caller-owned parser scratch
and must die before a completion is published. Their peak memory and library
preemption are outside this seam. The client creates no parser or parser worker.
The focused framing measurement uses 1,048,494 encoded field bytes at negotiated
J=1,048,576, with 16 optimized-build samples: median 30.084 microseconds and maximum
94.041 microseconds for final admission/framing. The native Console consumer
measurement separately uses 1,039,803 command-field bytes, above 99% of that J,
through the real Session and Client. Eight optimized-build final-poll samples
have median 52.166 microseconds and maximum 106.459 microseconds. The shared
parser and descriptor wait run outside that measured UI poll. The read-only
service returns its actual refusal after enqueue. Reconsider final framing
placement if consumer measurements exceed their frame target.

The client has exactly two physical lease records, including pending acquisition and retirement. It honors the smaller negotiated per-client policy and never raises a caller's explicit one. Acquisition reserves a vacant record before queue admission; at most one acquisition is pending. Cancellation retains correlation and releases any undisclosed returned owner. A third acquisition is refused while two records remain occupied, including while a release reply is delayed.

`stage_view` binds an acquired owned lease to a candidate without invalidating the display. `submit_view` validates its exact connection, unique view generation, LeaseId and full key. `promote_view` preserves the candidate token and retires the old display; `abandon_view` retires only the candidate. Release is deferred through ordinary capacity. A successful release or server-confirmed missing lease reclaims only its exact record. Local conservative expiry disables inspection but cannot prove remote disposal. Cached replies are invalidated only for their view; external immutable handles retain credit. Reply provenance includes connection, view generation and request ID. A return from A to B to A cannot revive the first A's reply. Identity counters fail closed on exhaustion. The compatible `begin_view` convenience installs or renews the display generation of an owned frozen lease without resetting its deadline. Expired inspection does not acquire another view.

Two fixed caller mirrors gain authority only from correlated acquired replies; they add no lease owners. View installation and role changes use local metadata and atomic per-slot validity snapshots, so the compatible frozen open never waits for a worker lock. The worker publishes deadline before its never-repeated acquisition incarnation and clears that incarnation before disposal or reuse. Caller Acquire checks bracket the snapshot with the expected incarnation. Release/Acquire stores and loads order the published writes before subsequent reads [@rust-atomic-ordering]. Observing a replacement deadline orders the final incarnation check after the clearing publication; a stale same-owner deadline is conservative. Expiry and retirement intentions name the exact incarnation. Full LeaseId/key metadata and connection identity remain independently checked. No lock spans I/O or response decoding.

Both held leases renew within ordinary capacity, including a retiring lease awaiting release admission. The earliest due conservative deadline wins, with stable slot order on ties. One non-Retired renewal is active globally; each lease retains its own renewal occupancy until its terminal reply. Retired internal flights keep decoder correlation, ordinary admission and byte credit, while allowing another lease's renewal only when ordinary capacity permits. At capacity one, a retained renewal may cause another lease to expire without disconnecting healthy session or engine transport. A late reply cannot revive expiry, clear another active renewal or mutate a reused record. Transient renewal and release refusal preserve ownership and retry with the supplied delay, or the smaller resolved refresh and renewal interval. Only cancellation uses reserved control credit. Acquisition and renewal deadlines begin at request admission, including queue time; response latency and cloned Lease metadata never extend them. The native GUI consumes these scopes for status-polled canonical handover; a notification stream remains unavailable.

The default cache allowance is 128 MiB, with at most eight ordinary requests, eight tile requests and two speculative tile requests. Explicit lower limits apply. A conservative credit ledger covers owned wire buffers, pending frame bytes, pair metadata, decoded results, cache storage and bounded queue bookkeeping. Fixed admission includes the actual Client/Shared layouts, their two records/mirrors/signals, Arc headers and per-request Command/Pending/Flight layouts before allocation, beside the existing queue/tree and synchronization allowances. Request encoding reserves eight bounded serialized lengths plus 2,048 bytes before constructing its wire buffers and expectation. Before retaining a response payload, decoding reserves sixteen payload lengths plus 4,096 bytes for the raw buffer, typed allocations and scratch. Immutable success and failure handles retain their allowance until the actual final owner drops, including caller-held handles after FIFO cache eviction, view invalidation or worker exit. `ClientError` exposes the original typed `ViewError` fields through its charged handle; small synchronous admission errors remain plain `ViewError`. Disconnection uses prepaid terminal-error credit. This is a requested-allocation bound, not process RSS. Fixed thread/runtime stacks are runtime baseline. Saturated byte credit produces an explicit resource error. Ordinary work cannot consume the prepaid cancellation allowance: sixteen times `12 * string_bytes + 2048`, plus 12,288 bytes for its request and partial output ownership. Renewal and deferred release prepay an allowance of the same size from ordinary credit. Child ledgers keep that parent reservation through their final caller-held error. Ordinary, terminal and control credit share the configured total cache cap.

Binary tile handles retain a smaller allowance after successful decoding. The
decoder keeps the full peak reservation through parsing and correlation checks,
destroys the raw frame, then refunds the unused part of its unique credit.
Retained binary credit covers the immutable owner and both Arc headers, record
vector capacity times the record layout, and label vector capacity. Metadata
keeps its independent JSON allowance. Clones preserve both owners' last-drop
rules. Capacity checks enforce the bound used by the foreground profile; an
unusual allocation exceeding that bound gives an explicit resource error.
The profile separates this retained bound from decoding peak headroom. Its
minimum tile charge also bounds the number of cache entries and their prepaid
bookkeeping. This uses the existing ledger and standard allocation layouts
[@rust-vec-layout], without another cache or allocation dependency. Reconsider
the bound when the decoded record layout or ownership changes.

Standard bounded channels, `try_lock` and atomic flags meet this single-worker ownership boundary without another dependency. The maintained bounded-channel alternative and its ownership limitation are documented in the [view protocol](/design/tools-and-ui/view-protocol/) [@crossbeam-channel]. Existing rustix supplies safe nonblocking descriptor flags and polling [@rustix-115]. Reconsider a transport framework if it preserves caller nonblocking behavior, exact tile pairing, reserved cancellation and charged external ownership with less code.

Tests split a complete metadata/binary reply at every byte boundary, reorder independent pairs, change each complete-key field and test absent binary EOF. Worker tests cover idle EOF, saturated ordinary admission, cancellation, stalled peers and frozen lease renewal. A real CLI test writes and reloads a library-backed checkpoint through the application section registry, starts `sc serve`, attaches through `sc rpc-proxy`, and verifies the source die, instance ID, oriented bounds and all five instance properties. Its run path includes spaces, quotes, a semicolon and `$()`. It also asserts exact read-only and unavailable errors, SIGTERM exit code 143 and owned discovery cleanup. These checks do not establish GUI or second-host acceptance.

Configured catalog tests cover per-client counts two and three, exact same-key owners, global refusal, fake-clock renewal and expiry. A held-command socket fixture preserves die `[10,20,70,90]` and instance property `transport_instance` while one of two leases releases; its terminal result remains `xxxx`. Worker tests retain an old renewal across slot reuse and another active renewal plus a held command, then validate exact terminal output `modules=17`. At ordinary capacity one, retained credit prevents admission until the late terminal is consumed, while session transport survives both scoped expiries. The actual executable test passes the same explicit two-lease policy to child and client, reads both old and replacement keys with die `[-100,-200,700,900]` and oriented instance `[13,29,23,34]`, and promotes only the candidate token. Its constraint mutation changes accepted identity without claiming changed geometry.

`Client::release_completed(request)` removes only the matching request's completed
response-cache ownership. It is idempotent and does not cancel pending work,
change display acceptance or remove other same-key replies. A caller-held handle
continues to own its full byte credit until its own final drop. The native net
inspector releases this cache entry when it receives the page, including a page
its selection guard rejects. Its one displayed page is then the only retained
net-page owner, so continuation and selection changes refund the old page
without waiting for cache pressure.

The native scene consumer also releases completed tile cache ownership before
checking its current viewport guard. Its scene and acceptance proof retain the
incumbent tile's credit; rejected completions retain no cache entry. This keeps
viewport replacement bounded without relying on request-side FIFO eviction to
make room for the larger response admission. A live managed-session measurement
using the detailed Ibex checkpoint and default limits retains 35,668,704 to
35,668,736 bytes across sixteen successive 65,536-record full-die viewport
replies. Inspection and the complete displayed key remain valid. Reconsider this
ownership boundary if the GUI needs to retain more than one accepted viewport.

Command reports and registry descriptions use a separate raw response ledger. The retained owner is the original exact payload capacity plus the actual immutable wrapper, credit allocation and Arc headers. The decoder prepays bounded borrowed-parser scratch separately and releases that scratch after validation. Output/schema nodes are skipped as raw JSON; required metric rows are validated one at a time with fixed witnesses. Escaped text uses reusable parser scratch and is discarded. The existing scratch reserve is 5P+4,096 bytes for a P-byte command payload, covering parser growth, field text and error formatting; it is not an estimate of an arbitrary output tree. Explicit `decode_report` or descriptor decoding materializes caller-owned allocations. Engine execution and trusted one-command bootstrap schema construction remain separate domains. Session status, registry discovery, command cancellation and terminal command delivery survive display changes; query display generations remain enforced. Query deadlines do not apply to engine commands, and cancelling a command preserves its eventual terminal outcome.

The JSON 1.7 writer routes registry commands, undo and redo through one worker, active slot and ticket family. Actions retain the original framed input and prepaid terminal; they use exact logical command-state authority at admission and execution. Required nullable command-state tokens survive report-unavailable fallback. Live undo/redo capabilities mean method support, including Busy and empty history. Checkpoint and ended owners advertise false. Pending disconnect drops unstarted input and output owners; a started action remains active and non-cancellable through actual completion. Session terminals survive display changes and do not promote geometry. Native and shell action controls and execution replay export remain unavailable.

Every available command report has `output`, `diagnostics` and `metrics`. The Session moves its canonical final metric vector into the transient report, preserving producer order, step, sequence, optional iteration, name and finite normalized value. No unit registry or geometry acceptance is inferred. Rejected operations can have metrics. Admission failures have an empty array. The existing fixed terminal backing returns an explicit unavailable report on overflow while preserving actual outcome, recovery, readiness, publication, key and command state. `RawCommandResponse::raw_metrics` borrows the exact validated array in the one retained frame; `None` means unavailable and `Some("[]")` means zero rows. There is no retained decoded metric tree or second vector. Live iteration observations remain unavailable. Reconsider this retained-range interface if canonical final metrics need different semantics, or a parser change invalidates the temporary ownership and scratch derivation.

Metric numeric, array and row readers use `deserialize_any` and fixed type errors, so malformed supplied strings never enter Debug formatting. Required `iter` still distinguishes missing from null. Rows require objects. Unknown field names use Display, without Unicode expansion. Borrowed string input needs no copy; escaped input reuses one scratch vector [@serde-json-observation-decoder] [@serde-json-observation-error]. On the pinned Rust implementation, byte-vector growth chooses doubling or the required length, with an eight-byte initial floor. Old and new scratch can overlap by at most 3P during growth; no error message exists then. Settled scratch is at most 2P. For an unknown field, formatted length Q is at most its decoded byte length plus 128 fixed grammar bytes. String growth and boxed conversion each overlap at most 3Q, giving at most 5P plus fixed grammar/error/vector bookkeeping. The unchanged 4,096-byte fixed allowance covers that bookkeeping; the frame and actual immutable owner are charged separately [@rust-rawvec-layout] [@rust-string-clone-layout] [@rust-vec-layout] [@rust-global-alloc-layout]. This bounds the metric validator's requested backing, including retained earlier escaped scratch. It does not bound allocator internals, RSS, runtime stacks or explicit caller-owned report decoding.

Always-on real-worker tests exercise net replies through a Unix stream and the
actual poll/cache path, including final-owner refunds. The opt-in native session
ownership test uses explicit checkpoint and service paths to inspect the real
clock net over two-row pages. It checks continuation, endpoint selection, changed
selection and rejected replies while preserving externally held scene
handles.

## Dependency choice

Standard `File::try_lock`, stable since Rust 1.89, provides nonblocking ownership and releases the lock when the handle closes [@rust-file-lock]. A separate locking crate is unnecessary. The dependency graph already contains rustix 1.1.5, released 16 September 2026. Its maintained upstream lists 1.1.6 on 27 October 2026; the direct dependency pins the existing 1.1.5 and uses its safe descriptor-relative filesystem calls, effective-user lookup and polling [@rustix-115] [@rustix-uid]. The crate offers Apache-2.0 and MIT license choices accepted by the repository policy. Standard filesystem APIs lack the required descriptor-relative no-follow and exclusive-rename controls. Existing tempfile supplies private staging files/directories. No general filesystem abstraction is added. Reconsider this choice if standard APIs supply these controls or supported platforms require another atomic exclusive socket-publication operation. Current exclusive socket publication supports Linux, Android and Apple platforms and reports unavailable on other Unix targets.

## Remote argv

The default process transport runs `ssh <host> <remote-command>` with one complete remote command argument. Its content is the POSIX-quoted words `sc`, `rpc-proxy`, `--` and the run path. The `--` word ends option parsing so a relative path such as `--help` stays path data. SSH joins its remote command arguments with spaces before execution [@openssh-command], so local argument separation alone cannot protect a remote run path. Single quotes protect each remote word; an embedded quote is represented by closing the quote, writing a double-quoted single quote and opening it again [@posix-shell-quoting]. Spaces, quotes, semicolons and `$()` remain path data.

A custom transport is an argv vector with an executable and exactly one whole argument `{run}`. One optional whole `{host}` argument expands to the validated host. Embedded, repeated and unknown placeholders are errors. Custom argv runs directly through `Command`, with no local shell interpolation. Host names accept ASCII letters, digits and `._-@:%[]`, cannot be empty or start with `-`, and cannot contain whitespace. Paths must be nonempty and contain no NUL. Child stdin and stdout carry protocol bytes; stderr is inherited. The process handle closes stdin before waiting; drop closes, terminates and reaps the child.

The tests use actual checkpoint files, framed socket requests, deterministic replacement fixtures and injected local processes. They verify real source identity, read-only errors, permissions, lock conflicts, session mismatch, stale state, symlinks, restart, cleanup and literal argv. These local fixtures do not establish second-host SSH acceptance.

## Journal reply ownership

The History decoder expects the request's fixed full key and limit. It rejects
wrong families, keys, excessive rows, oversized labels/cursors, inconsistent
continuation and an applied row after a redo-tail row within the page. It
retains no cross-page validation tree. Each decoded page uses the existing
typed-response admission, `16P + 4096` bytes for complete JSON payload P.
A charged immutable handle keeps that credit through cache removal and the
actual last caller-held clone.

Linux x86-64 fixtures measure a 40-byte row and 104-byte fixed query page.
Two maximum legal 4096-byte escaped Unicode labels produce P=9810,
161056 admitted bytes, 24610 measured peak bytes and 8456 bytes of page/vector/
label backing. A 1024-row empty-label page produces P=39090, 629536 admitted
bytes, 102882 measured peak bytes and 41064 bytes of value backing. Both
isolated parser windows free all measured allocations. These values describe
requested layouts and the named typed/parser owners, not allocator overhead,
toolkit caches or process RSS. Existing serde parsing and response ownership
remain sufficient [@serde-json-observation-decoder]. Exact and one-byte-short
server output and client admission fixtures exercise the complete encoded
History family; a retained clone preserves credit across the first drop.
