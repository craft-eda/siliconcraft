---
title: Native workstation
description: Local checkpoint and persistent live inspection, explicit samples and native visual review.
---

## Decision

The native workstation composes the shared Craft UI, menu, keymap and window
crates through `sc-craft-adapter`. The shared workspace and transactions own
panel arrangement. The shared docking renderer owns dock groups, tabs, iconic
flyouts and native floating windows for every arrangement. There is no separate
default dock renderer. The toolbar supports column switching, floating and
redocking. A tool hint strip sits above the status bar.

`sc-ui` owns local checkpoint and persistent live sessions, selection and UI preferences. `sc-render`
owns world-to-screen transforms, drawing, layer visibility and picking. Startup
is empty. File > Open checkpoint and Cmd/Ctrl+O open a checkpoint path; Open
sample separately chooses the illustrative layout and reports. Connected
inspection has actual geometry, properties, paged hierarchy, name search and
bounded net endpoint inspection with logical connections.
Connected timing and routed geometry remain unavailable in
that mode. Final command Metrics and current-publication journal History read
bounded metadata from their retained source owners. The connected Console runs discovered registry lines, help and commands,
including the final canonical metrics in its latest raw command report.
The canvas document title names the displayed checkpoint, sample or
empty state through the shared panel-content interface.

The status bar reserves measured coordinate and selection widths before sharing
the remaining space between session status and activity. Narrow layouts shorten
coordinate text and the live update control's label. Full coordinates, session
mode, Work directory, lease policy and activity details remain available on
hover. Status and activity have no minimum width that can push them over the
trailing fields.

The initial chrome uses the shared Medium Dark palette. Stored brightness is
explicit; all four shared brightness modes are available. The selected brightness
selects the matching egui theme, so OS appearance cannot mix light widgets with
dark panels. Inter and JetBrains Mono are bundled with their font notices.
Single-line input text and placeholders are left-aligned and vertically centered.
Hierarchy uses a 300 by 900 point preferred surface, clamped to the workspace.
The shared anchored flyout has fixed dimensions; detached native windows can be
resized and their geometry is saved.

The layout canvas uses its own geometry palette. Timing reports use blue clock
contributions, seafoam cells, mint nets, neutral adjustments and red violated
slack. Tool selection uses the shared coral accent. Report selection uses a
neutral row fill with an accent edge and unchanged text colour.

Timing arithmetic uses integer picoseconds. Path rows determine arrival,
required time and slack. The overview contains two independently scaled
magnitude budgets with individual data-path elements. Exact values belong in
hover tooltips and the result table, without a duplicate top summary. Table-row
delay bars remain separate from the overview.

## Evidence

### Local checkpoint ownership

`sc-ui --checkpoint PATH` opens locally. `--sc PATH` selects the matching service
executable; otherwise the companion `sc` beside `sc-ui` is required. A worker
creates a short private `tempfile` directory under `/tmp`, then launches literal
argv `sc serve --run RUN -- CHECKPOINT`. It preserves the inherited working
directory. It does not infer a library root from the checkpoint's location.
Checkpoint diagnostics, including missing or mismatched library DB0107, retain
their original text and code in the UI. Diagnostic storage is capped at 64 KiB.
Server stdout is discarded; the client's proxy stdout carries protocol frames.

The owner polls at 10 ms, bounds initial discovery readiness to 15 seconds and
checks process exit while draining diagnostics. These are reported local owner
policy values. A discovery file starts the reviewed client's owner-checked
proxy handshake; its presence alone never makes a scene ready. Client calls,
UI polling and drop do not read files, wait for processes or join workers.
Closing, replacing or disconnecting a session signals background graceful shutdown,
reaping and temporary-directory cleanup. The owner sends SIGTERM once to its actual
unreaped service child, drains nonblocking stderr beyond the retained 65536 bytes,
waits for the accepted or recovered writer boundary and reaps. Normal close has no
kill timeout. Failure to signal or reap reports an uncertain outcome before abnormal
forced termination. Existing standard process/atomic/channel
types, rustix nonblocking descriptors and the repository's tempfile dependency
meet this boundary without another process framework [@rustix-115]. Reconsider
the owner policy if measured checkpoint load times need another explicit limit.

The native executable and review helper enclose the event loop in
`with_local_shutdown`. Its `SessionWorkers` tracker registers every open before
the UI retains it, including openings that fail or are replaced. Dropping UI
state only signals shutdown. After the event loop returns or unwinds, the outer
guard signals every registered owner, releases its bookkeeping lock, then joins
the workers. Closing admission and taking registered workers share the same lock
as pre-spawn registration. A tracker cloned beyond the event loop refuses new
sessions before starting a worker, including while the drain is waiting.
Each server owner reaps its service, finishes its client proxy and removes only
its owned temporary discovery and limits directory. Finished owners are discarded
during registration, so repeated opens do not retain completed ownership records.
Worker panics and reaping failures are reported on stderr without replacing the
original event-loop error or panic.

Embeddings that open local checkpoints must keep the app inside
`with_local_shutdown` and pass its tracker to `with_startup`,
`new_local_for_review` or `Session::open_tracked`. Untracked `Session::open` keeps
the nonblocking drop contract and requires the embedding to provide its own
completion boundary. No worker joins while the native loop is active. Standard
`JoinHandle` gives unique completion ownership and waits for thread termination;
dropping it alone detaches the worker [@rust-join-handle]. This uses the existing
standard library rather than adding a lifecycle framework or dependency.
Reconsider the boundary if another host needs a different event-loop lifetime.

The shutdown regressions gate a real child before reaping and require post-loop
return to wait. A separate parent-process test checks exact owned child PIDs and
private directories after success, error and assertion unwind, including retired
owners. Client tests separately gate proxy reaping, check nonblocking drop and
report worker panic after cleanup. Repeated failed-open tests bound retained
completion records. The opt-in real-source ownership test uses the same outer
guard for both successful return and assertion unwind.

Hello and one acquired lease establish the inspection identity. A Die-only
LOD 2 tile over the full i32 domain supplies exact fit-design bounds, or explicit
unavailability. A missing die never triggers a fit of the returned scene envelope,
including when that scene is nonempty or truncated. The canvas and status state
that design fit is unavailable. Fit design preserves the stale/disconnected
status while displaying that hint. Stable viewport coverage begins with coarse
LOD 1, refines to exact geometry at camera-selected LOD 2, and requests labels
at LOD 3. Coverage uses a design-origin-aligned grid
with a power-of-two DBU span chosen so cells project to at least 512 logical
points. This is an application target, not a circuit-specific published
optimum; the 512-pixel
raster tile setting in MapLibre is only a separate-domain reference point
[@maplibre-raster-tilesize]. Grid origin and requested detail are independent:
camera movement within the same cell cover keeps tile keys, while scale selects
detail. Keys include the view authority, cell, layer, bounds mode, detail and
record cap.

The connection's admitted tile profile survives abandonment of the first live
candidate. A replacement gets a fresh authority and empty scheduler, then
receives the existing bookkeeping reservation after its interest is accepted.
Pausing or replacing initial loading does not reinstall the connection pools
or reuse abandoned geometry.

A truncated exact or label tile splits into its nonempty aligned children.
Each layer has a disjoint leaf cover, bounded by the admitted request and cover
capacity and the grid's finest level. Complete cached children and bounded split
hints survive overlapping interests. A refused refinement preserves the prior
cover and reports incomplete geometry; it does not increase the record cap or
memory limit. Coarse or older coverage remains visible while children load.
Labels can remain pending without blocking complete selectable geometry.
Current exact leaves remain resident while their layer waits for completion,
including leaves not yet visible. Reclamation protects their shared owners
through all cache aliases. Otherwise, admitting the next leaf can evict the
previous one and cause repeated requests. Complete exact descendants also
satisfy their coarse ancestor's demand. If the remaining protected owners do
not fit, the cover remains visible and the request ends as incomplete.
The parent/child fallback follows the published MapLibre tile lifecycle
[@maplibre-tile-lifecycle]. The existing grid, standard containers and `lru`
provide these operations without another spatial-index dependency.

The 1200 by 720 Ibex native click-and-zoom check uses checkpoint SHA-256
`66c5cfa83e5ac5994466303c01eb666cfaddb49fc29cd651991f8c78ce62658c`.
With default limits, the admitted profile permits 41,171 records per tile.
The wide cover completes with 280,065 distinct visible records, including 22
exact Pins regions refined below the root grid level. This is evidence for
bounded subdivision rather than treating a capped parent as final coverage.
Reconsider the refinement policy if measured request traffic or retained memory
outweighs the benefit; capacity exhaustion remains explicit.
The complete trace submits 156 tile queries. It verifies source
instances 0 and 7009, their full bounds and properties, and an empty marquee
between the close and wide clicks. The checkpoint hash is unchanged after
normal service shutdown. This is a correctness witness, not a repeated latency
or bandwidth measurement; source-unavailable geometry remains explicitly
separate from delivery completeness.

The bounded `lru` 0.18.5 cache reuses resident tiles. Its MIT licence and Rust
1.85 minimum version fit the workspace. Version 0.18.5 is maintained, with
0.19.0 as the latest listed release; its API supplies item-count LRU ordering.
Application admission accounts for actual bytes and last-owner lifetime
[@lru-0185] [@lru-0185-manifest] [@lru-changelog]. Same-view tiles compose
into one clipped `SceneCover`. Exact Pins become visible together
only when their requested detail is complete. Pool credits remain charged while
tile data is owned by cache entries, scenes or covers. The existing binary tile
codec and egui-wgpu renderer remain in use. Viewport and effective layer changes
retain same-view cached exact geometry during refinement. Coarse objectless
pin and row bounding unions are not painted as physical shapes: they cannot
identify pin categories or real row edges. Exact fallback geometry retains
the independent port-pin and cell-pin visibility settings. Readiness requires
coverage of the actual demanded area after fallback composition.
New interest replaces superseded pending tile work. Layer-control edits and the start of
each session poll synchronize the filter, including direct public visibility
edits. Worker completions notify egui after events are queued. After polling, the
workstation schedules the earliest session status, acquisition, observation,
opening or retry deadline. Console parser retirement retains a narrow
negotiated-cadence retry. The unconditional 32 ms repaint loop is removed; no
idle CPU or wakeup-rate measurement is available. Complete correlated tiles are validated by the client and
renderer before promotion. Completed viewport replies lose their client-cache
owner before acceptance, including stale replies. A failed open keeps the
displayed scene. Disconnect or lease expiry keeps explicitly stale geometry
with inspection actions disabled. The displayed lease renews through sc-view.
There is no remote GUI target.

Tile and session-status updates share one mode-aware status calculation.
Live views keep their live, paused or failed state during tile delivery.
Background detail refinement of a covered viewport does not add a transient
loading message; uncovered areas, incomplete geometry and unavailable source
layers remain explicit.

The maintained A→B→A revisit test on checkpoint SHA-256
`3d3c52559b27de3619afb4c4d65ba5b27a5b15b9af7f79634462672b18f4162a` records zero
additional tile queries and zero additional wire tile decodes when returning
to A. This is a result for that tested path. It does not measure latency, CPU,
RSS, frame rate, network bandwidth or GPU work.

Native measurements on the M1 MacBook Air use commit `c54484b3f211`, the
1200 × 720 dark default panel layout, the existing egui-wgpu renderer and a
fresh local live Work directory per case. The input checkpoint SHA-256 is
`66c5cfa83e5ac5994466303c01eb666cfaddb49fc29cd651991f8c78ce62658c`.
`cargo xtask ui-review --review-metrics` records 100 successful input bursts
per case after a separate warmup, with zero failures. Every measured endpoint
contains 280,065 distinct visible records, complete requested detail and no
resource incompleteness. Source geometry omissions remain explicitly partial.

| Case | Camera from first input, p50 / p95 (ms) | Complete scene from last input, p50 / p95 (ms) |
| --- | --- | --- |
| Overview pan | 69.003 / 81.867 | 12.295 / 14.637 |
| Overview zoom | 12.026 / 14.147 | 290.013 / 321.660 |
| Dense pan | 35.116 / 36.878 | 6.864 / 7.365 |
| Dense zoom | 6.903 / 7.585 | 229.739 / 238.342 |

All 400 measured input-to-scene windows issue zero tile requests and decode
zero tiles. Overview zoom changes tile interest and records 21 resident-key
hits per window; cover preparation totals 6.824 ms across its 100 windows.
The other three cases retain the same interest and reuse its cover. These
windows exclude opening, reset-to-origin gaps and idle. Total proxy bytes
read / written within them are 108,288 / 24,810 for overview pan,
216,810 / 50,286 for overview zoom, 66 / 198 for dense pan and
109,498 / 25,545 for dense zoom. Counts include session traffic and exclude
OS and secure transport framing; they are not tile compression ratios.

The four stable idle intervals last 1.004, 1.046, 1.009 and 1.016 seconds and
record 18, 19, 20 and 22 egui frames respectively, including the endpoint
frame. They show zero tile work, but do not establish low idle CPU or GPU
usage. The constant 128 MiB client admission ledger includes prepaid pools
and is not process RSS. Older partial-scene timings are not a comparable
complete-detail baseline. The saved measurement completion sidecars label
these runs read-only; their recorded live invocation and distinct persistent
Work directories establish the actual mode. The helper derives new sidecar
mode labels from the validated session options.

### Persistent local live view

`sc-ui --checkpoint PATH --live --command-run WORK` opens an explicit persistent
live service. The existing opener supplies the same Live session and required
Work directory fields. Read-only stays the default. The service alone claims a
new WORK; accepted work remains after normal close and failed startup. Path, claim,
limit-file and process work stays on the owner thread. Startup paths remain literal
OS strings and preserve the inherited working directory.

`LocalOpenOptions` carries mode, paths and optional `LimitConfig`. Live bootstrap
fills only an omitted `lease_per_client` with 2. Explicit 1 and global limits stay
unchanged. Policy resolves once; an all-explicit limits JSON file, bounded by the
service's 65536-byte limits-file policy, passes the same limits to child and client
before negotiated minima. Default read-only argv stays unchanged. Hello and status
must match the requested mode. WORK is explicit local configuration in status details.

Continuous update defaults on. One fixed SessionStatus snapshot polls at negotiated
`refresh_ms`, default 200 ms, including while paused or expired. Only the full
canonical current key authorizes acquisition. Observed and displayed keys stay
separate; publication readiness alone cannot promote geometry. Cadence ticks coalesce
changes into one acquisition and one candidate. Policy 1, global, publication and
byte refusals preserve valid old inspection; retries wait until another tick.

A candidate owns full-domain Die-only bounds or explicit absence and a complete
visible cover through credited reply handles. It starts with coarse LOD 1,
refines to exact geometry at camera-selected LOD 2, and adds labels at LOD 3.
Full token, request, viewport, layer filter
and observed-key checks precede promotion. Token, die, scene and proof swap in one
poll before painting. Selection, hierarchy, properties, net page, endpoint, cursors
and fit targets clear together; fresh browsing uses the new key. Pause retires a
candidate while keeping status and displayed renewal. Scoped expiry retains stale
pixels, clears inspection and suspends refresh until explicit resume; healthy
session transport remains usable.

The maintained real-source test uses the 20-instance checkpoint with policy 2,
explicit 1 and global capacity 2. It checks paused geometry/properties, actual
geometry-changing placement, refusal without inspection loss, stale references,
explicit reacquisition, source bytes, retained WORK and removed discovery directories.
Native review drives `db.stats`, explicit `init="center"` and `init="current"`
placement, and an SDC mutation through a background second client. It compares all
20 promoted instance bounds and selected properties with independently loaded
accepted checkpoints. One center placement moves `b0` from `[460,0,1840,2720]`
to `[1143,0,2523,2720]`. Keys, request IDs, policy, geometry, source SHA-256 and
graceful exit 143 accompany captures. These local checks do not establish a
notification stream or full workspace qualification. The current host
clamps a requested 1512 by 982 point window to 1440 by 794 points; exact requested-size
visual qualification is absent.

### Connected Console

The current local Session attaches one Console through its Workstation's shared
worker tracker. Opening candidates have no parser. Registry discovery retains
charged typed pages and an admitted page/row directory; only final cursor
exhaustion with unique ascending IDs enables matching. It loads one selected
description, never a schema catalog. The existing optional `sc-api/command_line`
feature supplies classification and schema-backed parsing. Its existing licence,
maintenance and workspace ownership make another parser crate unnecessary.

One parked parser owns each operation through classification, descriptor wait,
parse and encoding. A second submission returns Busy and is never replayed.
Cancellation invalidates publication immediately; nonpreemptive library work
keeps its owners until it returns. A retiring thread blocks another parser across
Session replacement. Actual `JoinHandle::is_finished`, rather than a stop flag,
releases that role. Shutdown signals and unparks all registered owners before
joining any owner after the event loop [@rust-join-handle].

The editor, directory, mailbox and completion share the Client's byte authority.
UTF-8 insertion refuses before growth. A submitted input overlaps a separately
admitted replacement editor and maximum negotiated completion backing. Only
admitted text, charged asynchronous error handles, charged raw terminal reports
or fixed unavailable outcomes cross publication. Schema, metadata, clap, JSON
parameters and error/help scratch die on the parser before publication; their
temporary heap and library-call latency are not a strict byte or preemption bound.
Thread runtime/stack and renderer/font caches are separate lifetime concerns.
Native selection replacement retains the selected bytes in the same fixed
backing until insertion succeeds or refuses. Refusal restores the original
UTF-8 bytes; deletion-only edits commit at the end of the editor paint. The
toolkit collapses a refused replacement's selection to its restored end. Reporting
the restored character extent keeps refused preedit text inside its composition,
so a later valid preedit or commit replaces it. Active-range metadata remains
the toolkit's visual metadata. Commit ends composition even when its replacement
is refused; the restored text remains committed, with the cursor after it.
Consecutive edits and active IME composition keep the toolkit's input ordering.
Synchronous descriptor refusal formats into the operation's existing completion.
After a consuming preparation or enqueue refusal, or before an operation has a
completion, the Console retains fixed error kind/code, key and correlation
metadata with a detail-unavailable message. It never allocates another maximum
completion to report that refusal.
Sized Arc reservations derive their concrete payload layouts from the pinned
Rust allocation path [@rust-arc-layout] [@rust-box-layout] [@rust-global-alloc-layout].

TextEdit undo snapshots are cleared after every paint. The Console separately
pre-admits its persistent editor state, undo-control Arc, one preedit string up
to editor capacity, and three surrounding-text slots up to 4000 bytes each.
The pinned toolkit uses exact-capacity string construction for those slots;
its observation clears compressed receipts before storing state. Reserving both
receipt slots remains conservative. Active IME composition is preserved. The
Console removes its owned Context/id state before refund, including replacement
and connection end [@egui-console-state] [@egui-console-output] [@egui-console-editor]
[@egui-console-store]. The pinned Rust `str::to_owned`, slice copying and String
clone paths request the copied byte length. The source-bound capacity witness
checks 4000-byte surrounding text, its clone and a 1048576-byte preedit copy
[@rust-str-owned-layout] [@rust-slice-owned-layout] [@rust-string-clone-layout].
Changing toolkit or standard-library allocation paths invalidates this basis.

With J=1048576, the test build admits 2110424 bytes at Console startup, including
the fixed test-gate slot and toolkit reservation. The tracker retains 64 bytes
for its actual shared stop/control owners until retirement. The concrete
admission test recovers each session's exact pre-Console client baseline after
the final owners drop. Gated submission adds exactly 2097152 bytes for replacement
editor and completion while retaining the original input. Production uses each
compiled payload's actual Layout; the test-only gate does not assert an identical
production mailbox size. This is requested allocation backing, not RSS.

Run and Enter share Session dispatch. Help and command lists remain local; Run
uses the sealed prepared-command seam and the original valid displayed key.
Protocol refusals remain Console results. Engine terminals retain operation and
request identity through later display changes. They do not install geometry:
pause and resume use the same status/acquire/stage/promote path as external work.
The incumbent scrolling output and centered editor retain only the latest result.
Available terminal reports include the completed operation's canonical metric
rows, including rejected outcomes. Their returned key describes actual Session
authority, not a claim that every row measured accepted geometry. An unavailable
report is explicit and distinct from an empty metrics array. Live metric
observations, whole-command undo/redo, knob controls,
full generated CLI examples, remote sessions and connected timing remain unavailable.

### Current-publication journal history

The connected History panel displays the exact publication's journal metadata:
source epoch, commit label and Applied or Redo tail state. Checkpoint mode is
explicitly read-only; live mode identifies the displayed publication. Empty
captured history, unavailable capture, loading, stale inspection and undisplayed
continuation pages have distinct text. The journal supplies transaction rows;
whole-command undo/redo remains unavailable.

One Session state retains one charged page or one charged error, one pending
request and fixed authority fields. It requests the first page when the panel
needs it and does not add a periodic poll. Next borrows the retained cursor
for a temporary caller-owned request. The incumbent page stays visible while
that request is pending, then its correlated reply replaces it. Completed
client-cache ownership is released even for stale History successes. Exact
connection, display generation, full key, LeaseId and request identity guard
installation. Display replacement, same-key lease replacement, expiry and
disconnect invalidate the page. Pausing keeps the displayed lease's history.
Connection replacement clears every History request identity, including retired
IDs. History page submission, installation and painting do not promote geometry
or change selection, fitting or Console state. Typed lease-expiry errors use the
existing inspection-expiry path.

Fixed-height `ScrollArea::show_rows` visits only visible rows. Width and a
monospace glyph advance determine the scalar budget before text enters egui.
History reuses the Metrics escaping/excerpt/input helpers. Controls and bidi
characters are escaped; ellipsis marks display elision. The full source label
stays unchanged only in the charged page. There is no full-label measurement,
hidden full-text tooltip, accessibility copy or second label bank. Paging
omission and shortened visible text are different states. Toolkit frame/font
caches remain outside this named-owner certificate
[@egui-observation-galley-cache; @egui-observation-font-pass].

A controlled two-commit publication with undo returns `first/1/Applied`, then
`second/2/Redo tail` through limit-one server/client paging. Separate leased
query fixtures preserve different captured journals under the same full key.
Headless toolkit tests exercise literal rows, both modes, empty/unavailable
states and 4096-byte escaped labels in both themes at ordinary and narrow
widths. Linux parser/owner measurements are recorded in
[view transport](/design/tools-and-ui/view-transport/). These fixtures do not
establish native screenshot acceptance.

### Final command metrics

The connected Metrics panel shows the current retained Console terminal's final
command metrics, including rejected results. It preserves that terminal's original
operation/request and expected key while another line is prepared. Outcome and
recovery remain visible; source and returned authority, readiness and publication
are available in a disclosure. Rows do not establish authority for displayed
geometry. No completed result, unavailable report, complete empty report, actual
zero, refused table and retained disconnected result have distinct states.

One projection belongs inside the Terminal beside its charged raw reply. Correlated
response routing constructs it once, including when Metrics is hidden; the next
Console poll also handles direct delivery. Paint only borrows it. Help, errors,
actual submission and replacement drop it with the incumbent presentation. Old
projection backing drops before replacement admission. A projection refusal keeps
the new complete raw Console result, and is not retried on paint. The disconnect
path that replaces Terminal releases the projection; connection end that retains
Terminal shows it as stale. Session replacement drops it. Projection neither
changes selection nor acquires or promotes geometry.

The table reuses negotiated `page_client_request` as an explicit, nonsemantic
row-prefix display limit L. Retained, total and omitted row counts are visible.
The complete report remains in Console. Names and steps of retained rows keep
their complete decoded UTF-8 in one P-byte arena, where P is the raw metrics
array length. Decoding cannot enlarge their total beyond their encoded source.
Values retain checked offsets into that same raw array, preserving exact numeric
tokens instead of reformatting floating-point values. Sequence and iteration keep
their source meanings; null iteration displays as absent. `string_bytes` does not
cap metric fields.

This reuses the existing pinned serde1.0.229/serde_json1.0.154 streaming readers,
borrowed RawValue and CallerBuffer rather than introducing a parser or dependency.
A borrowed five-field row is decoded at a time; text visitors copy into admitted
storage, and skipped rows are consumed and counted without retained text. Before
allocation, the Client admits checked `Layout::array<Row>(L)` bytes, P arena bytes
and the parser temporary bound. Row backing is destroyed before its CallerCredit;
CallerBuffer destroys its backing before its own credit. No wrapper allocation is
added. The raw ReplyHandle remains independently charged throughout.

The temporary certificate is 7P+440 requested bytes. In the pinned serde_json
reader, the outer borrowed RawValue scan and the row reader each have reusable
scratch at most2P; growth includes old/new backing at most3P. An unknown field's
Display-formatted error has length Q at most P+128 for this closed five-field
schema. Error growth or shrink-to-box overlaps at most3Q after parser growth
settles. Thus outer2P + inner2P + error3Q is at most7P+384. Two8-byte initial
scratch floors and the40-byte ErrorImpl add56. Text decoding follows destruction
of the row reader; wrong row/text/numeric types are rejected before any supplied
string reaches Debug formatting. The inner error is destroyed before a fixed
outer error is made. Checked arithmetic refuses unrepresentable bounds. Temporary
parsers and errors drop before temporary credit. This accounts for the actual
serde paths used here, independently of transport validation.
[@serde-json-observation-decoder] [@serde-json-observation-error]
[@rust-rawvec-layout] [@rust-vec-layout]

On aarch64-apple-darwin, Row is64 bytes. An actual registered `place.check` terminal
with P780 admits17164 retained bytes at L256 and5900 temporary bytes; requested
projection allocation peaks at17164 and returns to zero live bytes after drop.
One-byte-short admission refuses with the complete terminal intact. Escaped text,
Unicode unknown fields and malformed nested values across growth boundaries have
zero final temporary live bytes and remain within the source-derived bound.
Mutating row credit to refund while backing is retained fails the exact charged
delta witness. These are named JSON owners, excluding font/GPU caches, allocator
rounding and RSS.

Painting uses fixed-height `show_rows`, a Grid and clipped cells. Column sizing
does not measure source strings. A checked scalar budget is floor(cell width /
resolved positive monospace glyph advance). Missing finite usable geometry gives
no source excerpt. Only that many source scalars are inspected, without scanning
an entire combining cluster. Controls and bidi formatting are escaped inside the
bounded excerpt; output is at most10 bytes per scalar plus the3-byte ellipsis.
Name, Step, Value and context all use the same bounded egui input seam. Automatic
full-text tooltips are disabled, and no complete field enters hover/accessibility
text. Full stored fields and numeric tokens stay unchanged. Display elision and
row omission are separate. Existing Console access supplies the full report.
[@egui-metrics-scroll] [@egui-metrics-label]

At a fixed900×700-point viewport and default monospace font, a P936741 array of256
long rows constructs31 rows at the start and32 at the end. It submits2191 and2304
text bytes respectively. Observed cold/warm/start-to-uncached-end frame times are
recorded in the focused paint test; representative values are4.85ms,0.30ms and0.83ms.
For a900000-byte source field, a24-scalar excerpt has at most243 output bytes;
the excerpt and actual egui RichText input copy peak at405 requested bytes and
drop to zero. Passing the full field into that production input seam fails the
witness. Both themes and ordinary/narrow widths preserve source labels. These
measurements do not prove whole-egui memory or a frame deadline. Console still
paints its whole admitted raw report and is not viewport-bounded, so there is no
global responsiveness claim while Console is visible.

### Current activity and diagnostic receipts

The local Session uses its existing Client for one session-scoped observation
query at the negotiated refresh cadence. Catch-up pages use that same cadence.
Polling continues with Diagnostics hidden, continuous geometry updates paused or
inspection expired. Exact request, session, cursor, limit and local owner identity
precede display acceptance and generic error handling. Current activity cannot
acquire or promote geometry, change selection or replace a Console terminal.

Each successful page replaces the complete current attempt, label, state, root
counters, key, readiness and publication from `page.current`, including empty and
limited catch-up pages. Historical Progress and StepState records supply sequence
coverage only. Zero total displays exact units and an unavailable total. Positive
total displays exact done/total units without a percentage, clamping or ETA. The
current observation key is explicitly separate from displayed geometry.

Safe diagnostic rows retain the complete session/attempt/origin/task/diagnostic
sequence identity, whole code, declared severity, reviewed summary, safe activity
label and truncation flags. Actual policy finals update that identity with reported
severity or suppression; a standalone final does not invent a preview. A policy
receipt never asserts command acceptance. Server gaps give exact unavailable
sequence ranges. GUI eviction gives a separate omission count. Unmatched previews
across gaps remain uncertain. A sealed cut drains recorded finals before unmatched
previews become finality-unavailable. Disconnect or stopped delivery makes receipt
availability explicit; current attempt completion alone infers no disposition.
Diagnostics offer no geometry action or original diagnostic text/path/payload.

Two fixed banks make presentation and cursor replacement transactional. Each owns
one exact-capacity row Vec and one initialized text buffer, prepaid from the Client
ledger. With S=string_bytes and B=transient_bytes, capacity is the positive minimum
of transient_entries and floor((B-2S)/(2*(size_of(Row)+2S))). Existing Rust Vec,
the existing serde DTO decoder and Client caller credit suffice; no additional
parser, collection crate, connection or worker is introduced
[@rust-vec-layout] [@rust-rawvec-layout] [@serde-observation-content].

One validated raw page is decoded temporarily under caller credit, projected by
borrowing, then destroyed before refund. The source-derived requested-backing
certificate includes record Vec growth/reallocation overlap, bounded owned data
and temporary identity text, internally tagged Content maps and their growth,
escaped-string scratch, and error formatting/reboxing. The conservative error
text allowance is 10P+418 for actual raw byte length P; it does not rely on a
compact-token optimization. The largest fixed expected-name list has10 names
totaling121 bytes. Two lists with punctuation and wrappers fit418. Internally
tagged enum decoding consumes its Content strings rather than cloning a tree
[@serde-observation-content] [@serde-json-observation-decoder]
[@serde-json-observation-error] [@rust-global-alloc-layout].

On aarch64-apple-darwin with Rust b940084d7, serde1.0.229 and serde_json1.0.154,
the independent layout/allocation tests measure Observation<String>208 bytes,
Content32 and its tuple64, ErrorImpl backing40, Row112, N62 and bank backing
1,037,888 bytes under the1,048,576-byte projection cap. The maximum-text62-record
input P531,810 reserves21,824,478 temporary bytes; actual decode/project/drop
peaks at526,514 requested bytes with zero live bytes afterward. An exhausted
ledger refuses before decode and preserves the active bank, cursor and text.
An independent success-path bound omits the separately reserved error allowance;
a deep page clone exceeds that bound. These are named requested-layout owners,
not allocator size classes, RSS or a whole-GUI memory bound.

Rendering follows the existing label/scroll pattern without per-page widget IDs,
undo state or an observation transcript. Ordinary egui frame graphics, text shaping,
font atlas and text-layout caches lie outside that certificate. The pinned galley
cache flushes each active viewport pass and retains entries used in that generation,
so those paint caches do not retain an observation-page history
[@egui-observation-galley-cache] [@egui-observation-font-pass]. This basis changes
if DTO ownership, serde/standard-library allocation paths, the target layouts or
toolkit cache lifetime change. Measured admission refusal, parser peak or native
latency under larger limits can justify a different projection after review.

An M1 Air headless run through the actual Diagnostics panel used 62 retained rows,
4096-byte step and summary text, widths 900 and 1440, and both themes. Repeated text
took 8.9 to 12.0 ms for the first layout; distinct maximum-length step and summary
text per row took 106.9 to 118.3 ms. Cached frames took 0.3 to 0.6 ms. These are measured
inputs and outcomes, not a latency ceiling for all legal text. A tighter interaction
latency requirement would change the current full-label rendering choice.

Canvas, hierarchy and search share complete ObjectRef selection. Properties
display returned name, master, location, orientation and status fields. Paged
results retain truncation and continuation controls. A single canvas-selected
Instance uses required full `ObjectGeometry` from its existing charged properties
reply. The complete key, raw object, current request, connection and display must
match before it can change fitting. Accepted properties refresh bounds without
another query or retained geometry page. A matching retained endpoint keeps its
exact geometry. Without matching properties, the current same-key
`SelectionObject` row remains a source of full bounds. Clipped tile rectangles
never supply fitting bounds. Explicit unavailable properties override older row
bounds and display their actual reason. Unplaced objects remain inspectable
without invented geometry; module-instance aggregate bounds are unavailable.
Multiple selections have no Fit selected target. The canvas and properties use
DBU because the wire does not carry verified unit metadata.

The source-session canvas regression clicks Instance 0 in a clipped
`[500,100,510,110]` record with no matching browse row. The correlated property
reply supplies independent source bounds `[460,0,1840,2720]`; activating the
actual Fit selected button centers on `[1150,1360]`, with both full corners
inside the existing viewport margin. Removing property-triggered bounds refresh
fails this regression. This supports reusing the current PropertiesQuery and
ObjectGeometry instead of another lookup or cache. Existing serde types suffice;
no new crate is needed. New selectable kinds or multi-object fitting would
require their own exact source geometry and bounded ownership contract.

Selecting one net requests a bounded `NetPage` through the displayed key and
lease. The Properties panel shows each endpoint's name, bit, logical identity,
owner, original raw net, physical shape source, bounds and anchor, or its
geometry-unavailable reason. Joined identity and raw-only reasons remain
explicit. Direction and driver role are unavailable because the wire supplies
neither field. Instance property queries are not sent for other object kinds.
The panel reports total and omitted endpoints, unavailable endpoint geometry,
omitted page-local connections, truncation and continuation. Each continuation
drops the previous charged page and overlay before requesting its replacement.
On every net reply, the session calls `Client::release_completed` before its
selection guards, transferring cache ownership to the reply consumer. Rejected
replies also lose their cache entry. The client API removes only that completed
request's cache ownership: other replies, pending work, cancellation guards and
externally held scene handles remain valid and charged. Net pages do not use the
client response cache because the panel already retains the sole bounded page;
keeping completed pages there would accumulate superseded pages until byte
pressure evicted them. Continuation and selection therefore release the final
net-page owner without waiting for memory pressure.
Superseded page, selection and session replies cannot populate the current view.

`sc-render::InspectionOverlay` borrows that one charged page. It paints only
returned logical connection coordinates and endpoint shapes, using the existing
f64 anchored transform, clip rectangle, palette and geometry predicates. It
adds no database, geometry cache, index or dependency. Logical connections start
hidden and have an explicit visibility control in Properties and Layers. Port
pins and Cell pins independently control endpoint highlights by the supplied
geometry source (`IoPin` and `Pin` respectively), under the Pins master switch.
Net endpoint highlights also require Logical connections; selected endpoint
highlights do not. Hidden overlay geometry cannot be
picked. Picking a net endpoint returns its full logical ObjectRef, including a
port whose physical shape source is an I/O pin. Endpoint selection releases the
net page and lines, retaining only the selected endpoint's actual geometry for
highlight and fit selected. Another selection clears incompatible geometry.
Disconnect retains the coherent read-only page and scene with requests disabled.

The native source check uses the imported 20-instance sky130_flat design: die
`[0,0,29900,10880]`, four rows and ten physical I/O pins. Search, canvas selection
and properties agree on the real b0 identity and bounds `[460,0,1840,2720]`,
master `sky130_fd_sc_hd__buf_1`, location `[460,0]`, N and Placed. Its f0 case
checks FS at `[460,2720]`. These inputs exercise local inspection, not
large-design performance or timing qualification.

The same source check inspects the real `clk` net: Net 0, Pins 24, 31, 38 and
45, and Port 0 with physical source I/O pin 0. Its four CLK shape bounds are
`[550,3815,900,4465]`, `[8370,3815,8720,4465]`, `[550,6415,900,7065]` and
`[8370,6415,8720,7065]` DBU. The I/O bounds are `[160,0,300,140]`.
The source LEF CLK rectangle is `[90,975,440,1625]` DBU. The source DEF places
the four flops at `[460,2720]` FS, `[8280,2720]` FS, `[460,5440]` N and
`[8280,5440]` N. The service returns five endpoints, four logical segments and
zero omissions; every segment's coordinates match its returned endpoint anchors.
This checks a small complete page. The server's 2,051-pin test and decoded native
page tests separately check bounded continuations and exact omission display.

### Checkpoint acceptance helper

`cargo xtask bench view --design NAME --output NEW_DIR --sc PATH` uses
`bench/view.toml`, the pinned source inventory and the existing reference
synthesis helper. Its dedicated flow imports the library, netlist and constraints,
then runs floorplan, global placement, legalisation, detailed placement and the
legal placement check. Placement parameters match the timing benchmark's explicit
choices. Checkpoints record the intentional absolute compiled-library path.
The floorplan, detailed and check stages resolve through the existing step store,
including query aliases. Existing output paths are refused.

The helper loads each checkpoint independently through the section registry.
It compares the first, middle and last live instance in ID order with the real
asynchronous local client: full view identity, searched object identity, name,
master identity and name, integer DBU location, orientation, status and available
exact tile bounds. It reads every property, search and selected raw-net endpoint
page. The selected net's raw endpoint identities, names, bits and owners must
equal the checkpoint. Boundary-joined nets that add endpoints outside that raw
net require separate acceptance support. Exact core and timing-path inspection
remain explicitly unavailable. Application policy defaults and the helper's
sampling, page and timeout policy are recorded in JSON.

`--checkpoint PATH` validates an explicit checkpoint without a design name.
Its observations are marked unqualified, with the intrinsic checkpoint source
hash, SHA-256, top, dimensions, counts and library identities. A named placement
run also stays unqualified until native inspection and independent evidence
review. Reused mapped input does not imply a synthesis or equivalence verdict.
The helper preserves flow and synthesis logs and writes typed failure evidence.
Its outer owner joins the proxy and server on success, error and unwind.

This tooling reuses `sc-app` flow, store and section APIs, the existing `sc-view`
client and the repository's `sha2` dependency. It adds no checkpoint decoder,
source downloader, synthesis script or lifecycle framework. The opt-in
`SC_VIEW_TEST_SC` tests use an explicit companion and a genuine small checkpoint
with 257 endpoints. They require both net pages and cleanup after mismatch and
unwind. These tests establish local helper behavior, not pinned Ibex qualification.

### Snapshot scene renderer

On Unix, `sc-render::Scene::from_tile` accepts an expected complete `ViewKey`
and one `ReplyHandle<TileReply>`. The scene retains that handle and borrows its
records, labels and correlated metadata. Clones share the same response credit.
It stores only a geometry envelope, an unsupported-density flag and a layer-order
flag beside the handle. It adds no geometry cache or spatial index. The session caller checks
request generation and lease validity before constructing a displayed scene.

Rectangles use the die, core, row, instance, pin and blockage layers. Instances
have one instance style because the protocol does not distinguish cell and macro
classes. Logical segments require both the explicit segment value and the
logical-connections layer. Label records use their actual UTF-8 pool entry,
clipped to their returned rectangle; they do not supply inferred names or masters.
Only labels intersecting the canvas and at least 12 points wide and high are
laid out. Projected supplied rectangle height selects proportional text at
12 points below 20 points, 13 points from 20 to below 28, and 15 points from 28
upward. These finite typography choices let titles grow with zoom, then reveal
more of the source name as width grows at the capped size. Selection uses the
rectangle before canvas intersection, not absolute DBU scale. Supplied rectangles
may already be clipped by the source query. The painter measures the actual text
with four points of horizontal padding and reuses that galley when the full name
fits the exact available width, without width rounding. Otherwise it measures a
source suffix from the existing glyph advances and lays
out one shortened candidate with a leading ellipsis and a hard width bound.
The tentative suffix start advances to an extended grapheme boundary using
egui's existing Unicode segmentation helper, so combining marks and emoji
continuations stay with their cluster [@egui-scene-grapheme]. If suffix reshaping
still exceeds the width, one constant cached ellipsis layout replaces the
candidate. There is no repeated suffix search or separate segmentation library.
Before painting, the final measured width must fit the four-point inset and its
height must fit the supplied rectangle. Otherwise the label is omitted. Text
stays centered in the supplied rectangle with deliberate canvas clipping at
viewport edges.
The pinned egui API supplies single-row width bounds and trailing overflow
behavior [@egui-scene-text-layout]. The painter uses its existing font and galley
caches, with no retained label cache beside the charged scene
[@egui-observation-galley-cache; @egui-observation-font-pass].
Density values are retained as unsupported content and are not painted.
The scene exposes unavailable layers, partial status and truncation unchanged.
No missing die, core, row or pin geometry is filled with sample data.

The painter uses protocol layer order, then the unchanged source order within
each layer. The existing validation pass records whether every layer is in
nondecreasing order, including unsupported density records. Sorted tiles use one
borrowed slice traversal; arbitrary valid order uses the nine-layer filter
fallback. Both paths support reverse traversal without allocation or geometry
copies. Empty selection skips only the selected-object pass; ordinary inspection
overlays and the active marquee still paint.

The focused renderer measurement uses 65,536 visible 2-by-1-point instance
rectangles, a 600-by-400-point canvas, scale 1 and twenty warm frames on an
AMD Ryzen 7 7700 with the optimized test profile. Warm frame means are 2.849 ms
with no selection and 2.973 ms with one selected object. The 768-label control
uses 18-by-14-point rectangles and 12-point text, with a 0.553 ms warm mean.
These measure renderer frame construction, not input latency or native display.
A measured workload dominated by unsorted tiles would warrant revisiting the
fallback; the current choice adds no index or dependency.

Labels are decorative and supply no point or marquee selection targets. Point picking reverses visible physical paint order, with one geometric
preference: a winning Pins-layer Rectangle with exact Pin identity selects the
topmost visible Instances-layer Rectangle with exact Instance identity containing
the same point, if one is supplied. This does not infer pin ownership. Hiding
Instances allows direct cell-pin selection. Other physical winners, including
I/O pins, logical connections and blockages, keep their order. Same-key inspection
overlays retain their explicit priority. The preference requires at most one extra
bounded record scan on a physical cell-pin hit, with no per-frame work or cache.
Primary real-scene marquee selects only visible Instances-layer Rectangle
records with exact Instance identity and positive-area overlap with the box.
Partial overlap includes a cell; touching only an edge does not. It follows
physical paint order and returns each cell once. Inspection overlays add no
marquee targets. A box intersecting no visible cells clears selection.
Rows remain visible and point-pickable. Selection includes the full key and
raw database ID, including valid ID zero. Aggregate records have no selectable
identity. Hidden layers cannot be picked. Logical connections and density start
hidden; density has no supported visual encoding. Supplied placement rows and
the other real layers start visible. The placement-row toggle removes rows from
both painting and picking.
The connected Layers panel exposes Port pins and Cell pins, both initially on.
One record-aware predicate filters scene paint, selection outlines, point
picking and same-key inspection overlays. The Pins layer remains a
master switch for API users and does not reset either category flag. Objectless
Pins aggregates have no known category: they remain visible when either category
is enabled and the master is on. Other accepted typed sources follow the same
unclassified rule; they are never relabelled as pins. Overlay selection
keeps its logical identity even when its physical source has another kind.
Shared Pins unavailability is labelled as shared source information.
The one bounded viewport query requests only effectively visible layers. Pins
is requested when its master and either child are on; changing one child while
Pins remains effective changes painting and picking without querying again.
The existing protocol shares one Pins selector across both kinds, so a port-only
display still fetches cell-pin shapes. Turning every layer off requests a coherent
empty tile. Full-domain die discovery remains independent of display visibility.

A fixed nine-entry mask records desired and submitted layer identity, with the
seven initially visible layers as the default query. The existing bounded
protocol selector and fixed array need no new dependency. Changing effective
layers at the same viewport cancels obsolete tile requests and invalidates staged
candidate scene and proof. The displayed coherent scene remains, paint filtering
applies immediately, and status reports pending geometry. Exact current filter,
viewport, request and display authority are required for settling and promotion.
Failed admission retries the current intent; pause keeps displayed inspection,
and expiry keeps stale geometry without restoring authority.

The producer filters layers before its deterministic bounded selection. In the
`view_scene` mixed fixture, four instances compete with actual library pin shapes
and one placed port pin in `[0,0,120,40]` at a three-record cap. The all-layer query
returns instance IDs 0 through 2 and reports truncation. Pins-only returns both
cell pins and the port pin when there are two cell pins. With four cell pins, it
returns cell-pin IDs 0 through 2 and still omits the port pin. A narrow port query
recovers the same full-key IoPin 0 at `[98,19,104,23]`. Hidden layers therefore
cannot consume the response cap, but visible categories can still crowd each other.
The truncation notice remains visible when reported. Zooming in or hiding other
categories can reveal omitted geometry; neither pins-only nor the default view
guarantees complete pins at every zoom. Missing source shapes remain a separate
availability condition. Reconsider delivery if independent backend pin-kind
filtering or complete dense-view coverage is required.
All shapes and selection outlines share the canvas clip rectangle.

Real coordinates are exact source DBU, already projected to world orientation
by the server. The renderer applies positive Y up without applying orientation
again. The sample retains positive Y down. The shared transform subtracts a
world anchor in f64 before scaling and converts only the final screen position
to f32. Fit, pan, pointer-anchored zoom, visible bounds, point picking and marquee
all use that transform. Finite positive zoom spans `1e-12` through `4096` screen
points per world unit. A full i32 span is `4,294,967,295` DBU; fitting it in a
one-point area needs about `2.33e-10` points per DBU, above the minimum.
`fit_scene` also centers horizontal or vertical line envelopes, deriving scale
from their nonzero axis without padding or altering source geometry. Empty
scenes, point-only envelopes and nonfinite fit bounds leave the transform
unchanged. The rectangular `fit` path retains its strictly positive area check.
Returned scene
bounds enclose the clipped viewport records and do not claim full-design bounds.

The renderer reuses the pinned egui painter and the existing canvas palette.
For f64 segment proximity it reuses `kurbo` 0.13.1, already present through
egui's drawing dependencies. That release is dated 13 May 2026 and follows
0.13.0 from November 2025; the Linebender project publishes its source and
licenses it as MIT or Apache-2.0 [@kurbo-0131]. Its published line primitive
provides the needed nearest-point projection without another geometry model
or custom proximity algorithm [@kurbo-line-0131]. Marquee line intersection
uses the published parametric clipping inequalities, intersecting each axis's
allowed interval with the segment parameter range [@liang-barsky-slater-clipping, section 2].
Reconsider this choice if curved geometry or a different protocol
requires a broader geometry library.

The explicit `measure_visible_label_paint_cold_and_warm` renderer fixture uses
768 distinct supplied visible labels in a 600 by 400 point frame, 18 by 14 point
cells and a 12-point font on an M1 MacBook Air with arm64 macOS. In the optimized
test profile its cold frame took
16.880792 ms; the mean of 20 warm frames using the same egui context was
1.272916 ms. All 768 label shapes were painted. These are renderer
fixture-frame measurements, not native GUI or whole-process measurements.
Reconsider full-text measurement if visible-label costs prevent responsive pan
and zoom on supported hardware.

Tests use canonical encoded tiles and the bounded response decoder to construct
charged handles. They check raw ID zero versus aggregate records, full-key
identity, unchanged geometry backing, negative asymmetric bounds, full-range i32
fit, close-up inverse transforms near two billion DBU, layer order, hidden-layer
picking, marquee clearing, actual label offsets and lifetimes, and retained
partial/truncated metadata. The asymmetric case has bounds `[-700, -30, -610,
180]`; its higher world Y maps to smaller screen Y. Existing sample canvas
tests check its geometry and interaction independently.

### Sample and native review

The shared library is pinned at `b4afa6d22ae41bd36524c32dbcab3ff257ae4cdd`.
Its docking model, native windows and menu contracts replace local implementations
of those facilities. [@craft-libs-ui]
Application composition is checked against
`9997ff021503e4f323f084fb7e64618d209d0126`. [@craft-application-ui]
Source notices are retained in the adapter and UI crates. The matching egui and
windowing forks are pinned in the workspace manifest.

The fixture renderer has 34 selectable objects and 200,000 passive synthetic
cells. Passive cells do not acquire design object IDs. The setup report has
arrival 1.665 ns, required time 1.373 ns and slack -0.292 ns. The hold fixture has
arrival 0.610 ns, required time 0.323 ns and slack +0.287 ns. These are examples,
not measurements of a synthesized design.

`cargo xtask ui-review --output /tmp/workstation.png` launches the native wgpu
application with fresh preferences, captures a settled frame and closes.
`--width`, `--height` and `--panel` select a review surface. Optional `--input`
JSON injects bounded pointer and text events. `--system-theme light` or
`--system-theme dark` supplies OS appearance independently of `--brightness`.
`--settings PATH` reviews existing preferences JSON without modifying it.
Default review captures explicitly choose the sample; `--empty` captures startup.
`--checkpoint PATH --sc PATH` waits for local readiness. `--verify-local` runs
the source assertions above, checks failed-open retention, disconnect/reopen,
old-reference rejection and background server cleanup before capture. Pointer
and text events begin after real readiness. Connected capture metadata includes
the actual ViewKey, ObjectId, returned properties and source bounds.
`--verify-net` runs the same source and lifecycle assertions, verifies clock-net
geometry, hidden-overlay picking and endpoint cross-probing, then captures the
selected clock net. `--verify-local` still captures b0. Both include the actual
displayed page and visibility in capture metadata.
`--expectations PATH` instead consumes the helper's independently derived
`native-expectations.json` for a placed checkpoint. It checks the checkpoint's
path and SHA-256 before opening the window, then matches native search, selection,
properties, exact bounds and the first page of one selected net. Its input is
capped at 256 KiB, three instances with at most five properties each and 256 net
endpoints. The exact total and omission count remain checked; a higher-degree
net is recorded as partial native evidence. Independent xtask inspection checks
all its endpoint pages. The capture records actual session keys.
This mode requires available placed instance
geometry for its final selected-outline pixel check. It is separate from the
maintained `--verify-local` and `--verify-net` regressions.
`--verify-click` requires a checkpoint, its matching `--sc` executable and either
`--verify-local` or `--expectations`. It fits one independently expected placed
instance, waits for the correlated viewport to settle and sends primary press
and release through the native input hook on separate rendered frames. The
native Select tool and both pin categories remain active. The point is the
center of independent full source bounds, projected by the current camera.
There is no picker search. A higher-priority source object at that center is
recorded as an obstruction. Each click starts with empty selection and no
retained properties. The final canvas selection, full key, source ID, properties
and supplied bounds must match. Three matching settled camera and scene frames
precede input; the same camera and authority are checked through release.
The programmatic close-up fit is setup, not user zoom evidence.

`--verify-click-zoom` additionally requires `--verify-click` and `--expectations`
with two distinct placed cells. After the first accepted center click, one
precomputed wheel event expands the view to the independent die plus margin.
The helper waits for residual smooth scrolling and a matching wider tile to
settle. An actual primary marquee in a fixed outside-die canvas margin clears
the first selection and its properties before the second fixed-center click.
Missing margin, obstructed centers and pixel failures fail the fixture without
point, camera or input retries.

Zoom evidence retains four snapshots: before wheel input, the first observed
pending transition if any, the settled wider view, and the second click release.
It counts observed pending frames without retaining every frame. Each snapshot
records camera, desired and submitted rectangles, pending request, accepted query
coverage and full scene scope, tile metadata, visibility and selected objects.
Accepted coverage is saved when its exact scene request settles, never inferred
from returned geometry bounds. Native timing may expose no pending interval;
that is recorded without claiming a pending click. A held-reply connected test
separately shows the same center missing while outside incumbent coverage and
selecting its full-key instance after wider coverage arrives. Expired authority
retains geometry but cannot accept selection. These checks establish only the
specified centers and views. Console, live, clock-net and scripted-input captures
cannot be combined with click mode.
Click captures require at least 16 selected-instance outline pixels. Die pixels
are still measured, but the fitted cell can put every die edge outside the
viewport. This criterion has an explicit click-only tag in the sidecar;
ordinary source captures retain both outline requirements.
The local source check also requires final readback pixels for the gray die and
coral selection in regions projected from their actual source bounds. An empty
outline region fails the helper, even when the submitted paint list is correct.
The 1512 by 982 light capture of the 20-instance input contains 2,266 qualifying
die pixels and 652 selection pixels; the presence check requires at least 16 of
each to allow antialiasing and pixel alignment. Tests reject an empty image and
prove that PNG encoding preserves opaque outline colors. This checks the captured
native frame; it does not establish long-running raster reliability or other GPU
backends.
`--verify-console --console-state metrics-report` submits the fixed
`place.check --require report` line through the actual Console editor, retains
its real terminal, then captures Metrics. The source20 verifier checks the
complete report against independent values: 288560 DBU, 288.56 microns, 30
objects, 26 nets and eight metric rows with zero violations. It checks the
visible table title, operation and request, outcome, retained and omitted
counts, both short HPWL tokens and visible zero rows. Long names are checked as
bounded excerpts at their actual cell widths; complete names are checked in the
raw report. Painted rows are scoped to the actual Name and Value columns and row
bands below their headers. Only visible columns are required; Step, sequence and
iteration remain exact raw-report checks when their cells are off-screen.
Drawn elision uses the actual galley's truncation flag, source prefix and clip
bounds. Complete Console galley source is labelled separately from fully
visible text. The helper uses the real dock divider to provide vertical room,
then hides Placement rows through its actual checkbox and waits for the fresh
settled viewport before freezing the scenario's baseline. The recorded native
press/release and observed visibility setup expose the gray die outline without
changing the strict die-and-selection pixel check or the product's layer defaults.
It retains the source key, scene and selected object, and records the matching
executable hashes, protocol version and image dimensions. The source checkpoint
hash is checked before and after the owned session closes.
The 1512 by 982 clock-net captures in Medium Dark and Light contain 2,266 die
pixels and 208 selected first-endpoint pixels each, using the actual source
endpoint bounds for the selected-outline region.
`cargo xtask ui-review --output CAPTURE.png --verify-existing` opens no window.
It decodes the saved PNG and requires its source-region outline counts to match
the recorded raw capture counts, reporting exact pixel coordinates and RGBA
values. This separates file evidence from an image preview's presentation.
The adjacent capture metadata records native viewport names and rectangles.
The image captures the main viewport only, not detached native windows.
Captures establish visual evidence; model tests establish arithmetic and
interaction contracts. Neither qualifies performance for production designs.

### Application identity

The brand palette is turquoise `#22D3C5`, navy `#141B24` and near-white
`#F4F7FA`. Geometry cyan `#00FFFF` remains separate. The app icon depicts a hand
laying chip-shaped bricks. `assets/app-icon/siliconcraft.svg` preserves the
supplied source and metadata unchanged; its README records its SHA-256.

The asset layout follows the published application asset example: a canonical
SVG and committed PNG and ICNS exports. The application decodes only its PNG,
through the existing eframe PNG helper; a decode failure fails startup.
Generated tiles bake in antialiased rounded corners with radius 112/512 of the
content tile width. The existing SVG renderer renders the rounded-rectangle
alpha mask; the canonical source, colours and artwork placement stay unchanged.
The title bar uses the 256-pixel rounded full tile through one cached texture
painted at 18 points. The non-macOS viewport uses that same PNG. The macOS
viewport uses 512 pixels with the rounded content tile centered at 824/1024 of
the transparent canvas. Its radius follows the content width inside the margin.
No runtime corner mask or per-frame image decoding is needed.
[@vectorcraft-app-icon]

The pinned eframe native integration passes the viewport icon to its application
icon setter. On macOS that setter installs the running Dock and app-switcher
icon through the platform application API. X11 uses the window icon. Wayland
launcher integration is not supplied. The ICNS is a packaging asset, not an
installer. [@eframe-app-icon]

`cargo xtask brand` prepares bounded 16 to 1024 pixel exports with the already
locked resvg 0.45.1 (Apache-2.0 OR MIT), preserving aspect ratio and transparency.
The xtask-only icns 0.5.0 crate (MIT, Rust 1.87, maintained releases in February
and September 2026) encodes ten explicit modern RGBA representations: 16, 32,
128, 256 and 512 points at 1x and 2x density. Only its PNG feature is enabled;
its JPEG 2000 dependency is excluded. This reuses the existing PNG dependency
and avoids maintaining a format encoder. The sizes follow the platform's
published high-resolution icon set. Reconsider these choices if the native
integration changes or the maintained encoders cannot preserve the required
representations. [@resvg-0451] [@icns-050] [@apple-high-resolution-icons]

## Revisit when

A shared component cannot express a documented workstation interaction, the
connected engine requires a different snapshot or selection contract, or native
captures show that the shared composition cannot meet density and readability
requirements. Add domain behaviour behind the adapter before introducing a
second chrome or docking implementation.
