---
title: Build cache
description: The dev shell builds through the mbx build cache, on a workstation and in the batch jobs of a pool of hosts, with one store on the local disk of each host.
---

## Decision

The dev shell builds through [mbx](https://github.com/jdx/mr-boxington) (mr boxington), a Cargo build cache that restores matching compiler outputs from a content-addressed store and compiles the rest. GitHub Actions jobs build through sccache: their hosts keep an sccache store. `SILICONCRAFT_BUILD_CACHE` picks the cache by hand (page [Contributing](/contributing/#build-cache)).

The dev profile sets `lto = "off"`. Above opt-level 0 cargo otherwise runs ThinLTO between the codegen units of one crate, and with it mbx 2.2.0 keeps no incremental state for a crate that changes.

`target/` stays a folder of the checkout (`MBX_TARGET_VIEWS=0`). With its default, mbx moves the folder into its cache and deletes the least recently used ones over a budget or on a short disk, and a program started from the folder does not keep it. Flow runs start `target/release/siliconcraft` and last for hours.

Where the agent hosts must not run long builds, builds and tests of agent worktrees and merges run as batch jobs of the site scheduler (LSF) on a small pool of build hosts, submitted with `cargo xtask lsf` (page [Contributing](/contributing/#build-hosts)). The job may land on any host of the pool; the scheduler picks a free one. Each host keeps, on its local disk:

- one store of mbx, with a size budget that it enforces itself;
- one target folder per checkout, so a later job of the same checkout on the same host finds its build fresh.

The hosts of the pool can share an S3 bucket as a second level: mbx fetches from it what the store of the host lacks and uploads what it compiled. It is off unless the git config `sc.lsf.remoteEnv` names a settings file. The rules of this level (`xtask/src/lsf_remote.sh`):

- The address, the bucket and the key are in that private file, outside the repository. The job script holds only its path, and the log of the job masks the values.
- When the endpoint has a certificate that mbx refuses, a local tunnel (stunnel) accepts exactly the certificate the file names, and mbx talks to the tunnel on the loopback address. Certificate checks are never turned off.
- The log says whether the remote cache is on. When it does not answer, the log says so and the job builds with the store of its host.

The dev shell carries mbx (`nix/mbx.nix`), puts its Cargo shim first on `PATH` and unsets the sccache `RUSTC_WRAPPER` (mbx caches no Rust compilation while another wrapper is set). It prints one line that names mbx and its store; an unknown value of the variable, or an mbx that does not run, ends the shell with an error instead of a fallback to sccache. Every `cargo` of a run goes through mbx, also the ones in a nested `nix develop .#synth`, because the nested shell runs the same hook.

```mermaid
flowchart LR
  agent["agent worktree (shared file system)"] -->|"cargo xtask lsf"| lsf["batch scheduler"]
  lsf --> h1["pool host 1: target folders, mbx store"]
  lsf --> h2["pool host 2: target folders, mbx store"]
  lsf --> hn["pool host n: ..."]
  h1 <--> s3["shared S3 bucket (optional)"]
  h2 <--> s3
  h1 -->|"log"| agent
```

The pool, the profile of the scheduler, the scratch folder, the store budget and the path of the remote cache settings are local git config (`sc.lsf.*`). The repository names no host, path or site.

## Why

On a workstation many agent worktrees live side by side, and each new one starts from an empty target folder. sccache serves only the registry crates there; mbx also restores the workspace crates that another worktree built.

On a site with a batch scheduler the agent hosts are shared login hosts where long builds are not allowed, and the compute hosts share no local disk: a job on a random host starts from an empty target folder and builds the workspace cold. A job pinned to one host keeps its target folder but waits for that host, for hours when it is busy.

A pool of a few hosts, each with its own cache, gives both: the scheduler may pick any of them, and after a few jobs every host of the pool has most of the dependency graph in its store. A host that joins the pool, or whose store lacks a crate, takes it from the shared bucket when there is one. A shared store on the network file system is ruled out: the shared space is small, and mbx refuses a store on NFS.

A copy-on-write clone of a finished `target/` into each new worktree needs the worktree and the build on one copy-on-write file system of one host. On such a site the worktree is on the shared file system and the build on the local disk of another host, so the repository has no such clone.

## Choice of mbx

- **Fit.** It works at the compiler boundary and keys an action on its content, not on the checkout path, so a new checkout or a new target folder restores what another checkout built. It restores with reflinks (XFS with reflink, btrfs, APFS), so a restore costs metadata, not bytes. It runs no daemon: each Cargo command starts its own agent and the concurrent builds of a host share one permit pool and deduplicate identical compilations in flight. It caches the workspace crates that sccache cannot (sccache bypasses incremental compilations, so the dev shell ran every workspace crate through rustc directly), keeping its own incremental state for a crate that changes. It enforces a budget on the store (`MBX_GC_MAX_TOTAL_SIZE`) and collects by itself.
- **Limits.** A link that names a native library (`-l` from a build script) is not cached; in this workspace that covers most test and command binaries, which therefore link again, and their compilation runs with incremental state instead of a lookup. Restored debug information keeps the paths of the checkout that built it; `cargo xtask ci` forbids `env!("CARGO_MANIFEST_DIR")` for the same reason (`src/lints.rs`).
- **Licence and maintenance.** MIT. Version 2.2.0 of 2026-12-16; releases are frequent. It is not in nixpkgs at the pin, so `nix/mbx.nix` takes the release archive (a static binary on Linux) with the SHA-256 of its `SHA256SUMS`. It runs as a process and is not a dependency of any crate, so `cargo deny` does not see it.
- **Alternatives.** sccache with its cache on each host (the wrapper of the GitHub Actions jobs): the same per-host store, but no workspace crate is cached. sccache with S3: its keys hold paths, so another checkout finds nothing there either.

## Evidence

### Pool hosts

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
- A host with an empty store and no shared bucket builds cold; the stores are per host.

### Shared S3 bucket

Measured on 2026-12-24. Inputs: commit `88b21c8d3b`, the `synth` shell, step `N` with 12 build jobs in batch jobs of 12 slots on pool hosts of 48 cores that other jobs also used (load 14 to 33), an S3-compatible store on the site through the tunnel, mbx 2.2.0. Each run has a fresh clone, target folder and mbx store. One run per row.

| Run | N wall | N CPU | Hits | Transfer |
| --- | --- | --- | --- | --- |
| Empty store, no upload | 553 | 6046 | 0 | 0 |
| Empty store, upload to the empty bucket | 542 | 6007 | 0 | 4.4 GiB up |
| Empty store on another host, full bucket | 278 | 2918 | 696 of 711 | 4.4 GiB down |

- A host with an empty store needs half of the wall and CPU time with the bucket. The CPU time is that of a warm store (2878 in the table above).
- The upload costs no measurable time.

### Workstation

Measured on 2026-12-24. Inputs: `main` at `b6bd08d6e` with this dev shell and `lto = "off"`, 28 threads, btrfs with reflinks, 16 build jobs, a shared host. One run per row; the runs wait at most 10 minutes for a load below 8, so the wall times are rough. `Fresh` is `cargo nextest run --workspace --no-run` in a new worktree; the mbx store holds the build of another worktree at the same commit. An edit changes one function body, then builds the tests of the crate and the `siliconcraft` binary. CPU seconds of sccache include its server, which also serves other builds of the host, so they are an upper bound (without the server, `Fresh` is 6882).

| Step | mbx wall | mbx CPU | mbx load | sccache wall | sccache CPU | sccache load |
| --- | --- | --- | --- | --- | --- | --- |
| Fresh, empty mbx store | 600 | 7987 | 4 | - | - | - |
| Fresh | 257 | 3445 | 7 | 556 | 10053 | 56 |
| First edit of `craft-db` | 250 | 3121 | 7 | 320 | 4019 | 81 |
| Second and third edit of `craft-db` | 42, 24 | 90, 56 | 14, 8 | 48, 39 | 94, 67 | 34, 31 |
| First edit of `sc-timing` | 97 | 678 | 7 | 207 | 1054 | 42 |
| Second and third edit of `sc-timing` | 21, 20 | 31, 33 | 126, 11 | 40, 30 | 144, 39 | 32, 30 |

- In a fresh worktree mbx needs at most half of the CPU time of sccache. In later edits the two are close: the CPU times differ little and the load was higher in most sccache runs.
- The target folder held 24 GB with mbx and 49 GB with sccache after these steps.
- With the default ThinLTO of the profile (`main` at `586ea3b51`, same host): a fresh worktree took 1066 and 1186 s with sccache and 498 s with mbx; later edits took 38 to 104 s with sccache and 306 to 455 s with mbx, which is why the profile and the cache change together.
- The cost of `lto = "off"`: the tests of `craft-db`, `sc-timing`, `sc-synth` and `sc-route` (5147, all pass with both profiles) use 12 % more CPU time (4689 s against 4171 s, mean of two runs each).

## What would change it

- An mbx that keeps incremental state at opt-level 1 with ThinLTO (its documentation names rustc 1.100 for it): the profile can go back to the default if the edits stay fast.

- An S3 endpoint whose certificate mbx accepts: the settings file drops the pinned certificate, and no tunnel runs.
- A host of the pool whose local disk has no reflinks: mbx copies instead, slower and with more space.
- Native links that become cacheable (no `-l` in the closure of the test binaries, or mbx learning to describe them): the warm rerun drops by the link and test crate time.
- A pool host that leaves or a new one: only the git config `sc.lsf.hosts` changes.
