# sc-worker

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-kernel`, its same-layer exception. Owns worker processes: pinned external binaries that run one job per process. Pins and the manifest (`pin.rs`), the request and response exchange with budgets (`exchange.rs`), the runner (`run.rs`), process supervision (`proc.rs`), the knobs (`knobs.rs`) and the codes (`codes.rs`). The `sc-test-worker` binary serves the tests.

- Depends on `sc-api`, `sc-core` (`digest`: the hex form of a digest and the streamed hash of a file; `names::plain_file_name`), `sc-kernel`, `blake3`, `rustix`, `serde` and `serde_json`.
- Codes use the prefix `WRK`, in `CODES`.
- Design page: `design/platform/worker-processes.md`.
- Test: `nix develop -c cargo nextest run -p sc-worker`.

## Invariants

- The manifest is `SC_WORKERS`, else `libexec/siliconcraft/workers.json` below the directory of the executable or its parent (`Workers::locate`; a set variable always wins, also when the file is missing). A relative `path` of the manifest is relative to the manifest's directory.
- A worker is a pinned binary. Its blake3 digest is checked once per `Workers` set, before its first start (`WRK0003`).
- The worker starts with a cleared environment plus `LC_ALL=C` and `TZ=UTC` (`Process::spawn_env` adds variables for the equivalence tools and drops any entry named `LC_ALL` or `TZ`), in its own process group and in the job directory.
- Budgets are semantic and placed by the exchange. Running out of one is `Outcome::Exhausted`, not an error. This crate never invents a budget.
- The hang guard is wall-clock time and non-semantic. It fails the step (`WRK0103`) and never reaches a result.
- Cancellation is polled. A cancelled job kills the process group and returns `KRN0003`. On Linux it also freezes and kills the sampled process tree through pidfds.
- `proc.rs` is the one place that starts and watches a child: `Process` (own process group; on Linux the sampled tree is held through pidfds, or by pid and start time on a kernel before 5.3, and killed frozen-then-`SIGKILL`, also on drop; a helper born and orphaned between samples escapes unless it is in the group), `watch` (wall limit, cancellation and, on Linux, a tree memory cap sampled every `MEMORY_POLL`) and `capture` (a pipe whose reader keeps at most a cap). Elsewhere a memory cap returns an unsupported error and helpers outside the group can survive. `run.rs` and the equivalence `Runner` in `sc-app` both use it; `pin::digest_file` is the shared digest check. Nothing here may use `unsafe`, so a child cannot be put in a session of its own.
- Names of workers, tasks, files and outputs use only `A-Za-z0-9._-` and are not `.` or `..`.

## Recurring mistakes

- Never read a worker's output through a pipe in a thread. A worker's standard input and output are files, so a full pipe cannot block the runner. `capture` is for tools whose output has no cap; its reader drops what exceeds the cap.
- A failure keeps the job directory and carries the tail of standard error. Success removes the directory.
