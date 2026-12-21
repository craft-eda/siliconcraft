# sc-worker

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-kernel`, its same-layer exception. Owns worker processes: pinned external binaries that run one job per process. Pins and the manifest (`pin.rs`), the request and response exchange with budgets (`exchange.rs`), the runner (`run.rs`), process supervision (`proc.rs`), the knobs (`knobs.rs`) and the codes (`codes.rs`). The `sc-test-worker` binary serves the tests. `offload/` runs a job of an engine on another host (configuration types and checks `config.rs`, transports `transport.rs`, the store `store.rs`, inputs `input.rs`, job files `job.rs`, submit to clean `run.rs`); `sc-test-engine` is its test engine (tests and help examples), `sc-test-ssh` and `sc-test-rsync` are stand-ins for `ssh` and `rsync` that record their arguments and act on local folders (`tests/it/offload_ssh.rs`).

- Depends on `sc-api`, `sc-core` (`digest`: the hex form of a digest and the streamed hash of a file; `names::plain_file_name`), `sc-kernel` (also `try_map_costed`, the parallel hash of the offload inputs), `blake3`, `rustix`, `serde` and `serde_json`.
- Codes use the prefix `WRK`, in `CODES`.
- Design page: `design/platform/worker-processes.md` (offload: its section "Offload to another host"). Reference of the offload configuration and job files: `formats/offload.md`.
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
- Offload: every file the host writes (`status.json`, `result.json`, script output) is untrusted, read with a cap and refused with its own code; every assumption about the host is on `formats/offload.md` (the programs it needs) or a key of the host configuration with a default and the note `WRK0228`. A file enters the store only under the hash of its content, checked on the host and re-hashed here after the copy. The phase of an ended job comes from its folder (`end`, written by the start script), not from the clock; a job folder is made in one rename with a token, the start script and a clean act only on the folder with their token, and a rerun and a clean change it under one lock. The engine stays in the process group of the shell in `pid` (`timeout --foreground` under a wall-clock limit), so a cancel reaches it. Text of any size goes to a remote command on standard input; every local path is absolute before a tool sees it. Offload codes are `WRK0201` to `WRK0241`, one meaning each.

## Recurring mistakes

- Never read a worker's output through a pipe in a thread. A worker's standard input and output are files, so a full pipe cannot block the runner. `capture` is for tools whose output has no cap; its reader drops what exceeds the cap.
- A failure keeps the job directory and carries the tail of standard error. Success removes the directory.
