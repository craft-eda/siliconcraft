---
title: View server
---

## Decision

`sc serve CHECKPOINT --run DIR` loads one checkpoint and serves its tile pyramid and its inspection queries over HTTP/1.1 on a Unix socket. With `--live --work DIR2` it also runs commands on a session that owns the loaded design, and publishes a new pyramid after each command. A viewer needs no database code: it reads tiles from [the tile pyramid](/design/tools-and-ui/view-tiles/) and asks the server for the facts behind a pick (properties, name search, hierarchy, net endpoints). Python and agent front ends use the same routes.

**Load and pyramid.** The server takes the lock of the run directory first, then loads the checkpoint with the checked service import (`store::load_service_input`: the tool version and, with `--hermetic`, the build and worker pins are checked, a copy of the file is read) and takes one `Arc<Snapshot>` of the database. The pyramid is the sidecar `DIR/tiles/<checkpoint hash>-<builder version>.sctiles`. A sidecar that opens as an archive is reused; a missing or damaged one is built (a damaged one with note `APP1406`) into a temporary file in the same folder and renamed, so a reader never sees a partial archive. The build notes of the pyramid (`TIL0101` to `TIL0111`) are printed.

**Routes.** The routes below are `GET`; the live routes further down add `POST`. The content id (hex) of the pyramid is part of every query path, so an answer never changes under its URL and is sent as immutable; the status and control routes carry no id and are never cached.

| Route | Answer |
| --- | --- |
| `/v1/meta` | the archive header as JSON (content id, world, `zmax`, die, the database units per micron or null, the layers with content, the technology layers with their kinds and directions, the groups of tiles) |
| `/v1/t/{cid}/{group}/{z}/{x}/{y}` | the compressed blob of a group of a tile (`p`: the placement layers; a number: that technology layer); `ETag` is the blob hash, `If-None-Match` gives 304, an empty blob is 204, another content id or a bad address is 404 |
| `/v1/t/{cid}/{z}/{x}/{y}?g={groups}` | the blobs of several groups of one tile in one body: `g` lists groups (`p` or layer indexes) ascending, unique and known, else 400; the body has one frame per group in that order, a header (group u16, status u8: 0 empty or 1 present, length u32, 16 byte blob hash; little endian) and the blob; an empty blob is a frame marked empty and the reply is 200; `ETag` is a hash over the groups and blob hashes, `If-None-Match` gives 304 |
| `/v1/{cid}/object/{kind}/{id}` | properties of one object: name, kind, the box `rect` `[x0, y0, x1, y1]` in DBU of a placed instance, and ordered named fields |
| `/v1/{cid}/search?q=&after=&limit=` | instances, then nets, whose name contains `q` (case sensitive), in creation order |
| `/v1/{cid}/hierarchy?parent=&after=&limit=` | the top module, or the children of `parent` given as `kind:id` |
| `/v1/{cid}/net/{id}?after=&limit=` | the pins and ports of one net, each with the box of its instance |

`kind` is `module`, `instance`, `net`, `pin` or `port`. A page is `{"items": [...], "next": cursor or null}`; a cursor is the position after the last row, so it stays valid while the design does not change, and the work of a call is bounded by the page size and the rows scanned to fill it. The queries are the functions of `sc-app::inspect`; the server only parses the request and writes JSON.

**Limits.** One resolved configuration holds all of them: a page of at most 1000 rows (default 100 when `limit` is absent), names cut at 4096 bytes, a request target of at most 8192 bytes, 256 connections at once, 8 threads for queries, 4 for I/O, 30 s for the headers of a request (also between requests on a kept connection). A request over a limit is refused (4xx), never clamped. A bad request is always a 4xx with `{"error": {"code", "message"}}` and never a panic: unknown or repeated parameters, broken percent escapes, text that is not UTF-8, numbers that do not parse or are out of range, a cursor past the end, a page size of zero or above the limit (400), an unknown kind, row, route or content id (404), a method other than `GET` and `POST` (405), a `POST` to a route that takes none (404), a long target (414), a body over the limit (413), a command route on a server that was not started with `--live` (403), a command while another runs (409).

**Threading.** One task per connection on a small multi-thread runtime. Tiles and metadata are a slice of the memory map and are answered inline. A query runs on the bounded blocking pool against the snapshot; it holds no lease, no lock and no catalog and cannot change the design. A client that reads nothing stalls only its own connection (the next request of a connection is read after the previous reply is written), and the connection limit bounds what stalled clients can hold. The output of a route depends only on the checkpoint, never on the thread counts. The serial parts are the load of the checkpoint and the pyramid build, which has its own parallel plan on the [pyramid page](/design/tools-and-ui/view-tiles/).

**Discovery.** `DIR/session.json` is `{"schema": 1, "socket": "session.sock", "content_id", "pid"}`; `DIR/session.sock` is the socket and `DIR/session.lock` is held by the server for its lifetime. The rules are these, and each failure has its own code:

- The directory is not a symbolic link, belongs to the user, is not writable by others, and keeps its identity (device and inode) from open to every later use (`APP1401`).
- The three files belong to the user, have mode 0600, one link, the right kind and are not symbolic links; `session.json` is at most 4096 bytes with no unknown field (`APP1403`).
- The socket is bound inside a private staging folder and moved to its name without replacing anything, so it is never visible with a permissive mode. A stale socket (connection refused) is removed, a live one is `APP1402`.
- A second server on the same directory fails on the lock (`APP1402`). A client (`sc_server::discovery::discover`) accepts a record only when the socket answers, the lock is held and the server reports the content id of the record; the PID is information and never authority.
- Dropping the server removes the socket and the record, only if they are still the files it created.

A failure to publish the socket or the record is `APP1404`, a stop on an I/O error while serving `APP1407`, a failure of the pyramid sidecar `APP1405`, a failed or panicked live rebuild `APP1409` (the status shows it as `build_error`), a thread or signal handler that cannot start `APP1410`; a connection that cannot be accepted for the moment (no file descriptors) is the note `APP1408`, once per run of such errors, and the server goes on after a short wait. `sc serve` stops on SIGINT or SIGTERM with exit code 0. A status long poll holds its connection, so the connection limit counts it.

## Live sessions

`sc serve CHECKPOINT --run DIR --live --work DIR2` loads the checkpoint as the input of a `Session` (the checked service import, a store in the new run directory `DIR2`, which must not exist: `APP0501` otherwise) and enables the bounded history (`--history-commands`, default 200 accepted commands; the bound is a command count and nothing else). The undo, redo, recovery and history rules are those of the session: the server calls `run_interactive`, `undo_interactive` and `redo_interactive` and adds none of its own. Without `--live` the `POST` routes below answer 403 `read_only`; the status, history and observation routes answer 200 and describe a server that runs no commands.

| Route | Answer |
| --- | --- |
| `POST /v1/command` | `{"command": id, "params": {...}, "knobs": {name: value}, "expected": key}`: runs one registry command and answers when it has finished with `outcome` (`accepted` or `rejected`), `recovery`, `readiness`, the new `key` and `command_state`, `output`, `diagnostics` and `metrics` |
| `POST /v1/undo`, `POST /v1/redo` | `{"expected": command_state}`: takes back or restores the nearest whole accepted mutation; answers like a command |
| `POST /v1/cancel` | cancels the command that runs (409 `not_running` when none does) |
| `GET /v1/status[?after_epoch=N]` | mode, `epoch`, `content_id`, `activity` (`idle`, `command`, `undo`, `redo`), `building`, `readiness`, `key`, `command_state`, `changed_tiles`, `previous_content_id`; with `after_epoch` it waits up to 25 s for a view newer than `N` and then answers with the current state |
| `GET /v1/history` | `max_accepted_commands` and the accepted commands in order: sequence, parent, command id, `disposition` (`applied`, `undone`, `abandoned`) and `action` (`undoable`, `query`, `barrier`) |
| `GET /v1/observations?after=&limit=` | the live events (step begin, phases, progress, metrics) after number `after`: `{items: [{seq, event}], next, first, gap}`; `gap` is true when events after `after` were dropped from the ring |

`expected` is what the status gave (`key` for a command, `command_state` for undo and redo). A command issued against another state is refused before it runs (409 `stale_state` or `stale_command_state`), a full history is 409 `history_full`, a command the registry refuses (unknown command, bad parameters) is 400 `refused` with the diagnostic, and a body that is not what the route takes is 400. `params` is a JSON object (empty when absent). The body of a request is at most 1 MiB (413).

**One writer.** One thread owns the session and runs one job at a time. A job that arrives while another runs is `409 busy` and is not queued, so a client always knows what state its command was issued against. Status, history, observations, queries and tiles never wait for the writer: they read the published view and a mirror of the session that the writer refreshes after each job.

**New views.** After a job that changed the design the writer hands the new snapshot to a builder thread. The builder builds the whole pyramid in the background (the latest snapshot wins when several wait), names the file by its content id (`DIR/tiles/<content id>.sctiles`) and publishes it: the epoch grows by one, the status long polls return, and `changed_tiles` lists the tiles whose bytes differ from the view before (`null` when the grid changed or more than 4096 tiles differ, which a client reads as "all"). The pyramid is rebuilt whole; no dirty rectangles are used. A job that leaves the design as it was (a query, or an undo that returns to an earlier state with the same bytes) publishes nothing new unless the content id changed; an undo back to the first state gives the first content id again.

**Two views at most.** The previous view stays served under its content id for 60 s after the last request for it (tiles and queries), so a client that still draws from it is not cut off; then it is dropped, and the file of a pyramid the live server built is removed with it. The pyramid of the checkpoint (`DIR/tiles/<checkpoint hash>-<builder version>.sctiles`) is never removed.

**Observations.** The session sends its live events to a ring that keeps the last 4096 of them with numbers that only grow. The ring is bounded by its count; a slow reader loses the oldest events and sees it in `gap` and `first`.

**Cancel.** A command that is cancellable (its meta says so) ends early when `POST /v1/cancel` arrives; the session rolls the command back as it does for any failed command. The answer says that a cancel was requested while a job was claimed; it is best effort for a job that has just been accepted or has just ended.

**Failures.** A failed rebuild keeps the old view and the status shows `build_error` (`code`, `message`, the `epoch` of the view that stayed) until a rebuild succeeds; the build notes and errors are also printed as they happen. A panic of the session thread answers that job with 500 `session_panicked`, frees the slot, shows the reason in `failed` of the status and makes every later job 503 `session_failed`; a panic of a build is a `build_error`. Neither leaves `activity` or `building` set. The previous view and its file are dropped when its time has run out, checked on the next request or status, not by a timer; the files of views that share a content id are shared and removed with the last of them.

## Evidence

The behaviour is pinned by tests over a small checkpoint on a temporary socket: all routes with paging, more than twenty bad requests, a client that pipelines 20,000 tile requests and reads nothing while another client fetches 20 tiles and a search in under 3 s (it takes the ordinary time; with the connection loop changed to serve one connection at a time the same test fails at 5 s), the modes and owners of the files, the lock, stale and foreign records, the reuse of a sidecar and the rebuild of a damaged one, and the `sc serve` process answering and stopping on SIGTERM. For the live session: a command that moves an instance gives a new content id through the status long poll, with the changed tiles listed, the old id served and then dropped after its time; undo returns to the first content id and redo to the second; a command, an undo and a redo sent while one runs are 409 and the running one ends on a cancel; a stale key, an unknown command and malformed bodies are refused before anything runs; the observation ring pages by cursor and shows a gap after it wrapped; the `sc serve --live` process runs a registry command and refuses an existing work directory. (Mutations that keep the previous view for ever or accept a second job while one runs fail these tests.) The pyramid numbers (build time, size, route bytes) are on the pyramid page. The rebuild time per command was not measured (the fixture design builds in a few milliseconds, which says nothing about a large one), and the service has not been measured on a design of millions of cells; the query cost is the page size times the rows scanned, with no index, so a search for a rare name scans every instance and net row.

## Responsiveness gate

`cargo xtask view-bench` (`bench/view.toml`) builds the tile pyramid of each design in the file, serves the checkpoint with `sc serve` on a private socket and replays one camera route against it: fit the chip, four zooms toward a corner, eight pans at the finest level and four zooms out. The route is run by `tile-route`, a model of the fetch policy of the workstation with as many connections as the workstation has fetch threads (`sc_tiles::http::CLIENT_CONNECTIONS`, 16; the command refuses a `route.conns` that differs). The link is injected on the client side: 50 ms for every request and one shared 20 Mbit/s for all connections. The command fails when a gate is missed, naming the design, the gate, the value and the limit. The limits are data in `bench/view.toml`, and a design can override them.

| Gate | Measured | Limit |
| --- | --- | --- |
| G1 build | wall time and sampled peak memory of `sc tiles build` | per design; the large design: 120 s at 28 threads, 24 GiB |
| G2 size | archive bytes over checkpoint bytes | 0.25 |
| G3 first picture | time until no hole is left in the first full-chip view | 1000 ms |
| G5 pans | 95th percentile of the time until the view is sharp (every needed tile cached or known empty) | 300 ms |
| G5 zooms | worst time until sharp over (bytes of the step over the link rate plus two round trips); the longest time a hole is on screen; the most request rounds of a step | 1.2; 50 ms; 4 |
| G5 route | bytes and requests of the whole route | per design |
| G6 tile size | 99th percentile of the compressed tile sizes | 256 KiB |

A zoom never shows a hole because the nearest cached ancestor, at least the root tile, is drawn at once; the hole gate therefore checks that an ancestor is there, not how blurred it is. What a zoom may cost is the time the bytes need, so its limit is the floor of the link and not a fixed time. The time a step takes is at least its request rounds times the round trip, which is why the rounds are gated as a count. G4 (the frame time of cached pans and zooms) needs a GPU and belongs to the workstation.

`--all-groups` replays the same route with every group of tiles on (every technology layer), the groups of a tile in one request; the bytes and requests of that route take the `_all` limits of the design (`route_bytes_all`, `route_requests_all`, `g5_zoom_rounds_all`), and are only reported when a design has none. It is a manual measurement, not part of CI. The default route shows the placement group only.

The route runs in real time with injected sleeps, so a loaded host moves every time. In `cargo xtask ci` the limits on times (G1 wall time, G3, the pans and the zoom factor) are multiplied by `ci.time_factor` (2) and the best of `ci.route_runs` (3) runs counts; sizes, bytes, request counts, rounds, holes and memory keep their plain limits. `--strict`, and every design that is not part of CI, uses the plain limits and one run. Ibex, placed by our flow from the pinned RTL, runs in `cargo xtask ci` when the tile crates, the server or the xtask stack change. The 11.8 million object design is a manual entry that needs a checkpoint of the current schema (`SC_VIEW_REDMULE_CHECKPOINT`); it has not been measured.

On the placed Ibex (the pins and cell obstructions of each technology layer included: 333 blobs, 2.45 MB archive) at a load of about 24 to 45 on the NAS, the pyramid builds in 0.18 s and 0.16 GiB, the archive is 19 percent of the checkpoint, the first picture takes 0.11 s, the pans 0.06 s (95th percentile), the worst zoom 0.91 of its floor in three rounds, and the 99th percentile blob is 47 KB; the whole route with the placement group is 0.20 MB in 110 requests, and with every group on 2.2 MB in 110 requests (the groups of a tile come in one message). The routed Ibex of the corpus (sky130, 13 technology layers, 33.0 million rectangles, a 442 MB checkpoint) is a manual entry (`ibex-routed`, `SC_VIEW_IBEX_ROUTED_CHECKPOINT`), run strictly on the NAS at a load average of 24 to 33: the pyramid builds in 6.0 s and 3.6 GiB, the archive is 39.5 percent of the checkpoint, the 99th percentile blob is 44 KB and the first picture takes 0.18 s. The placement route is 2.4 MB in 351 requests, the pans take 0.07 s (95th percentile) and the worst zoom 1.10 of its floor in four rounds. With every group on the route is 48.9 MB in 366 requests, the pans take 0.59 s (the bytes need it at 20 Mbit/s; the limit of this mode is 0.8 s) and the worst zoom 0.99 of its floor. With 8 connections the 42-tile zoom would need six rounds.

## What would change it

- A design where the scan of a name search is too slow: a name index built at load or stored beside the pyramid.
- Clients across machines: TCP with authentication in place of the owner-only socket (the routes do not change).
- A design where the whole-pyramid rebuild after a command is too slow to follow an editing session: dirty rectangles from the journal, so that only the tiles under them are encoded again.
- More than one writer or a queue of commands: a queue needs a rule for the state each command is issued against, which `409 busy` avoids.
