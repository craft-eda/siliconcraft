# sc-server

## Purpose

Layer 5. `sc serve CHECKPOINT --run DIR`: the HTTP service that gives a viewer the tile pyramid and the inspection queries of one checkpoint. The tile routes come from `sc-tiles`, the queries from `sc-app::inspect`. Design page: `design/tools-and-ui/view-server.md`.

## Invariants

- One resolved `Config` holds every limit (page size, text length, connections, blocking threads, header timeout, URI length). A request that asks for more than a limit is a 4xx, never a clamp.
- Queries run on the blocking pool against an `Arc<Snapshot>` taken once; no query holds a lease or a lock, and a request never changes the design.
- A bad request is a 4xx with a JSON error body and never a panic: unknown parameters, duplicate parameters, invalid UTF-8 or percent escapes, numbers that do not parse, cursors past the end, page sizes of zero or above the limit.
- The run directory, `session.sock`, `session.json` and `session.lock` follow the owner and lock rules of `discovery.rs`: the user owns them, mode 0600 (the directory is not writable by others), one link, no symbolic links, the identity of the directory is checked before every use, PID is metadata and never authority.
- The pyramid sidecar `DIR/tiles/<checkpoint hash>-<builder version>.sctiles` is written to a temporary file and renamed, so a reader never sees a partial archive.
- Output of the tile and query routes depends only on the checkpoint, never on the thread count or the clock.
- With `--live` one worker thread owns the `Session` (`live.rs`); no other thread touches it. A job (command, undo, redo) that arrives while another runs is `409 busy`, never queued. Routes read the published views, never the session: the status, the history and the key of the session are a mirror the worker refreshes after every job.
- A view is a snapshot with its pyramid and is named by the content id of the pyramid. Publishing makes the old current view the previous one and drops the one before; at most two exist. The previous view is served until nobody asked for it for `previous_ttl`. A pyramid built by the live server is named `<content id>.sctiles` in `DIR/tiles/` and its file is removed when its view is dropped; the sidecar of the checkpoint is never removed.
- The builder thread builds the latest snapshot only (older waiting ones are skipped); a build whose content id equals the current view's publishes nothing.
- The observation ring is bounded by its count only; numbers grow without end, and a reader sees a gap when its cursor is older than the oldest held number.
- A route that starts from a net uses the view's net index (`View::net_index`, a `LazyNetIndex` built once by the first such request, shared by concurrent ones, dropped with the view); it never scans the pin, segment or via tables.
- The timer of a view (`timing.rs`, `ViewTiming`) is built by `sc_app::served_timing::build` on a thread of its own, once per content id, by the first `timing/summary` or `timing/paths` request or a `rerun`. No request waits for it: until it is ready they answer with the state (202 running, 409 failed or unavailable). A build is cancelled when the view stops being the current one, is dropped, or `cancel` arrives; a thread of an older generation never writes the slot. Path walks hold the timer mutex, so they are the one query that locks; the walk is bounded by `max_paths` (or `max_path_scan` with `from`). A design without library set is `TIM0108`, one without a clock `TIM0501`, both `unavailable`.
- `LazyNetIndex::get` builds on the rayon pool and blocks concurrent callers, so it is never called from a rayon worker (it would starve the build; a debug assertion checks it). Queries run on tokio's blocking threads, which are not rayon workers, and tests start callers with `std::thread::Builder`.
