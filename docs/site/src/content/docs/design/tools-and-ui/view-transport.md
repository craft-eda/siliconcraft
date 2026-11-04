---
title: View transport
description: Checkpoint serving, local discovery and SSH relay.
---

`sc serve --run DISCOVERY -- CHECKPOINT` loads a checkpoint and serves a persistent session. Checkpoint mode permits registered query commands; `--live --command-run WORK` explicitly enables mutations in a fresh run directory. Both preserve the source checkpoint. The serving handle owns the workers and publication lifetime; shutdown stops admission, cancels work and waits for its terminal boundary before cleanup. See [serving](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/serving.rs) and the [CLI view commands](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-cli/src/view.rs).

## Discovery ownership

A private run directory holds discovery metadata, a Unix socket and a persistent lock. The lock, not the recorded PID, establishes server ownership. The server verifies ownership and file types, stages the socket privately and publishes discovery atomically. Cleanup checks file identity and does not remove replacements. These checks assume cooperating same-user processes; they do not protect against another process with the same user's full filesystem authority. The discovery client checks the lock, socket and framed hello before accepting the session. See [discovery](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/discovery.rs).

Command-capable attachment verifies the peer's effective user ID. Linux uses rustix and Apple/BSD uses the safe `nix` adapter [@rustix-peercred; @apple-getpeereid; @nix-getpeereid]. `nix` 0.31.3 is MIT licensed and maintained, with the required socket and user features [@nix-0313]. Unsupported command targets fail closed. Reconsider this dependency if the supported platforms or available safe APIs change.

## Local checkpoint client

The workstation starts a local service and attaches through a proxy. A background client worker owns transport I/O and process cleanup; UI calls and drop do not wait for it. An explicit shutdown handle provides a completion boundary outside the event loop. Frames and retained replies remain bounded by negotiated limits and ownership credit, including while a caller holds a reply. A fixed worker and standard synchronization primitives avoid a separate process or reactor framework. See [client ownership](https://github.com/zarubaf/siliconcraft/tree/main/crates/sc-view/src/client) and [managed sessions](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-ui/src/session/managed.rs).

The server advances each nonblocking connection in bounded passes and executes queries in a fixed worker pool. A stalled reader retains its output credit but cannot grow an unbounded queue or block another connection. In an Ibex overview-wheel workload, a 210-byte cancellation failure encountered shared-credit contention while the client output count and bytes were zero. Failure-frame credit is prepaid per connection to support delivery under contention. Reconsider the allowance if measured startup pressure outweighs that benefit. The workload does not establish general throughput or fairness.

Session observations are a bounded stream of progress, step state and safe diagnostic receipts. Gaps explicitly report lost records. Observation keys describe their source session and do not grant a display lease. Full diagnostics remain in command reports. The implementation is in [observations](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-view/src/observation.rs) and [telemetry](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/telemetry.rs).

## Remote argv

The default remote transport invokes SSH with one POSIX-quoted remote command containing `sc rpc-proxy --` and the run path. SSH combines remote command arguments, so each word is quoted before transmission [@openssh-command; @posix-shell-quoting]. A custom transport is a direct argument vector with exactly one whole `{run}` argument and an optional whole `{host}` argument. Protocol bytes use standard input and output; diagnostics use standard error. Local process and socket tests cover argument handling and ownership; they do not establish second-host SSH acceptance. See [transport](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-view/src/transport.rs).
