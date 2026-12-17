---
title: Build cache
description: Builds and tests of agent worktrees run as batch jobs on a pool of hosts, through the mbx build cache on the local disk of each host.
---

## Decision

Builds and tests of agent worktrees and merges run as batch jobs of the site scheduler (LSF) on a small pool of build hosts, submitted with `cargo xtask lsf` (page [Contributing](/contributing/#build-hosts)). The job may land on any host of the pool; the scheduler picks a free one. Each host keeps, on its local disk:

- one store of [mbx](https://github.com/jdx/mr-boxington) (mr boxington), a Cargo build cache that restores matching compiler outputs from a content-addressed store and compiles the rest, with a size budget that it enforces itself;
- one target folder per checkout, so a later job of the same checkout on the same host finds its build fresh.

The dev shell carries mbx (`nix/mbx.nix`). `SILICONCRAFT_BUILD_CACHE=mbx`, which the job script sets, puts the Cargo shim of mbx first on `PATH` and unsets the sccache `RUSTC_WRAPPER` (mbx caches no Rust compilation while another wrapper is set). The shell prints one line that names mbx and its store; any other value of the variable, or an mbx that does not run, ends the shell with an error instead of a fallback to sccache. Every `cargo` of the job goes through mbx, also the ones in a nested `nix develop .#synth`, because the nested shell runs the same hook. The GitHub runner and the CI VMs keep sccache.

```mermaid
flowchart LR
  agent["agent worktree (shared file system)"] -->|"cargo xtask lsf"| lsf["batch scheduler"]
  lsf --> h1["pool host 1: target folders, mbx store"]
  lsf --> h2["pool host 2: target folders, mbx store"]
  lsf --> hn["pool host n: ..."]
  h1 -->|"log"| agent
```

The pool, the profile of the scheduler, the scratch folder and the store budget are local git config (`sc.lsf.*`). The repository names no host, path or site.

## Why

The agent hosts are shared login hosts where long builds are not allowed, and the compute hosts have no shared cache: a job on a random host starts from an empty target folder and builds the workspace cold. A job pinned to one host keeps its target folder but waits for that host, for hours when it is busy.

A pool of a few hosts, each with its own cache, gives both: the scheduler may pick any of them, and after a few jobs every host of the pool has most of the dependency graph in its store. A shared cache on the network file system is ruled out: the shared space is small, and mbx refuses a store on NFS.

A copy-on-write clone of a finished `target/` into each new worktree needs the worktree and the build on one copy-on-write file system of one host. Here the worktree is on the shared file system and the build on the local disk of another host, so the repository has no such clone.

## Choice of mbx

- **Fit.** It works at the compiler boundary and keys an action on its content, not on the checkout path, so a new checkout or a new target folder restores what another checkout built. It restores with reflinks (XFS with reflink, btrfs, APFS), so a restore costs metadata, not bytes. It runs no daemon: each Cargo command starts its own agent and the concurrent builds of a host share one permit pool and deduplicate identical compilations in flight. It caches the workspace crates that sccache cannot (sccache bypasses incremental compilations, so the dev shell ran every workspace crate through rustc directly), keeping its own incremental state for a crate that changes. It enforces a budget on the store (`MBX_GC_MAX_TOTAL_SIZE`) and collects by itself.
- **Limits.** A link that names a native library (`-l` from a build script) is not cached; in this workspace that covers most test and command binaries, which therefore link again, and their compilation runs with incremental state instead of a lookup. Restored debug information keeps the paths of the checkout that built it; `cargo xtask ci` forbids `env!("CARGO_MANIFEST_DIR")` for the same reason (`src/lints.rs`).
- **Licence and maintenance.** MIT. Version 2.2.0 of 2026-12-16; releases are frequent. It is not in nixpkgs at the pin, so `nix/mbx.nix` takes the release archive (a static binary on Linux) with the SHA-256 of its `SHA256SUMS`. It runs as a process and is not a dependency of any crate, so `cargo deny` does not see it.
- **Alternatives.** sccache with its cache on each host (the current wrapper): the same per-host store, but no workspace crate is cached. A shared remote cache (sccache or mbx with S3 or a cache server): no such service on the site, and the shared file system is too small.

## Evidence

Measured on 2026-12-17. Inputs: commit `4e96e0707`, the `synth` shell, batch jobs of 32 slots on pool hosts of 48 and 64 cores (local disk XFS with reflink), each run in a fresh clone and a fresh target folder on the local disk. `N` is `cargo nextest run --workspace --no-run` (every test binary). `C` is `cargo xtask ci --full --no-test-cache` up to its first failing step, which was the same step in every run (formatting, clippy with all features, the feature variants of `sc-app`). Times are wall and CPU seconds of the step; a warm run is a new checkout and a new target folder on the host of the cold run, with the same store.

| Cache | Run | N wall | N CPU | C wall | C CPU | Hits |
| --- | --- | --- | --- | --- | --- | --- |
| none | cold | 246 | 6507 | 518 | 6225 | - |
| sccache | cold | 219 | 5770 | 525 | 5818 | 0 of 1129 |
| sccache | warm | 226 | 5773 | 535 | 5864 | 0 of 1129 |
| mbx | cold | 228 | 6182 | 477 | 5626 | 0 |
| mbx | warm | 98 | 2878 | 109 | 837 | 1383, no miss |

- A warm mbx run takes 207 s for both steps against 705 s cold (3.4 times less wall time, 3.2 times less CPU time); the clippy and check steps alone 4.4 times less wall time. A cold mbx run costs no more than a run without cache.
- sccache finds nothing for a new checkout and target folder: its keys hold paths, and it cannot cache the workspace crates.
- What stays in a warm `N`: 196 links that name a native library, which mbx does not cache.
- The store held 10 GB after both runs; a target folder 24 to 26 GB with mbx, 66 GB without (mbx keeps no incremental folders of cached crates).
- Results: the same tests passed and the same tests failed with and without mbx.
- A host with an empty store builds cold; the stores are per host.

## What would change it

- A remote cache service on the site: mbx can read and write one (`[remote]`), and a cold host would then fetch instead of compile.
- A host of the pool whose local disk has no reflinks: mbx copies instead, slower and with more space.
- Native links that become cacheable (no `-l` in the closure of the test binaries, or mbx learning to describe them): the warm rerun drops by the link and test crate time.
- A pool host that leaves or a new one: only the git config `sc.lsf.hosts` changes.
