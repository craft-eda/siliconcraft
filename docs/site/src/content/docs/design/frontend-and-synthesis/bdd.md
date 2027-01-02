---
title: BDD package
description: The one BDD package of the workspace, a port of the BDD core of CUDD, the measurements that chose it, and what would change the choice.
---

## Decision

The one BDD package of the workspace is `craft-bdd`, a faithful Rust port of the BDD core of CUDD 3.0.0 [@cudd-300]. It has no dependencies (layer 0). No crate of the comparison below fits as it is, so the package is our own, ported from the fastest one.

- **Why a port of CUDD.** CUDD is the fastest candidate on every workload: 4 to 6 times faster than `oxidd` on the next-state windows, and 100 times faster at sifting. It has every operation the users need: `Cudd_bddLeq` and `Cudd_bddRestrict` that build nothing or little, sifting on request, and node limits inside the operations. The port has those operations and is as fast as CUDD on every workload measured (same results, equal or lower time at 1 thread and at 8 managers, see "The port against CUDD"). It is deterministic (one thread per manager, garbage collection at points fixed by the sequence of operations), and needs no C build and no `unsafe` code.
- **Why not the crates.** `cudd-sys` [@cudd-sys-repo] downloads and builds the C code at build time (not hermetic), its licence CC0-1.0 is not on the allow list, and every call is `unsafe`. `oxidd` [@oxidd-tacas24; @oxidd-repo] is slower, pulls 39 crates, starts two threads per manager, and its node cap counts garbage, so a window near the cap can end differently in two runs. `biodivine-lib-bdd` [@biodivine-lib-bdd-repo] has no shared node table, no reordering and no care-set `restrict`.
- **What is ported.** The unique table with complement edges and garbage collection, the computed table, reference counts, `ite`, `and`, `or`, `xor`, `xnor` and their limit forms, `leq`, existential and universal abstraction, `restrict`, `constrain`, `cofactor`, `compose`, sifting and `Cudd_ShuffleHeap` (called by the caller; automatic reordering is not ported), the DAG size, the minterm count and the support. Each function names its CUDD function. The memory layout differs (an arena of nodes and indices instead of pointers); the steps of each algorithm do not. CUDD is under a BSD-3-Clause licence, kept in `crates/craft-bdd/LICENSE-CUDD` and in the header of each file.
- **How it is tested.** The tests are written from the interface and from the behaviour of real CUDD, apart from the port: truth tables up to 8 inputs for every operation, canonical handles, reference counts, limits, determinism, and exact parity with real CUDD on 148 windows (sizes, minterm counts, implications that hold, the sizes of abstraction and restriction, and the size and order after sifting).

## Inputs

The comparison ran on main at `d7e4f8b1702c00f0acb0f9e172786265857a1c14`. The harness (`bddcmp/`), the fixture generator and the fixtures are on the branch `research/bdd-compare` at `aa3efd1852c942a1c33ebabc796d2f89378b74f1`; they are not on main, on a host with 8 cores and 16 threads that other jobs shared (the load average is given for each row), release build, one fresh manager per window.

Fixtures are `.aag` windows of the Bit IR after the Word passes of the stage `lower`, written by the ignored test `bdd_fixtures` of `sc-synth` from the Word IR text of `io.write_word`:

| Set | Source | Licence | Next-state windows | Mux windows |
|---|---|---|---|---|
| ibex | `ibex-small` configuration of Ibex (`bench/frontend/ibex.toml`), 1894 flops, 83 without an enable | Apache-2.0 | 28 | 40 |
| cva6 | `cva6.default` (with its macro views), 31250 flops, 19766 without an enable | SHL-0.51 | 40 of 12516 | 40 of 22094 |

- A next-state window is the data cone of a flop without an enable, cut at a depth of 8 levels (small set) or 14 levels (large set). The cut nodes and the flop output `q` are free inputs. At least 8 gates and at most 48 (small) or 96 (large) inputs.
- A mux window is a tree of at least 3 levels of 2:1 multiplexers (`s&x | !s&y`), followed through the data operands up to 5 levels (small) or 7 levels (large). Selects and other operands are free inputs.
- Windows are picked at a fixed stride, so a run is the same each time. Small set: 68 next-state and 80 mux windows, up to 43 inputs and 157 gates (next) and 38 inputs and 93 gates (mux). Large set: 68 and 80 windows, up to 88 inputs and 295 gates (next), 39 inputs and 141 gates (mux). The largest root BDD has 422 (small) and 1946 (large) nodes.
- The small set is stored with the tests of `craft-bdd` (`crates/craft-bdd/tests/data/`), with its licences in `data-sources.toml`. No RTL text is stored.

Workloads, per window, with the variables in the order of the window inputs:

- **build:** one manager (per window), the BDD of every gate and of the root.
- **leq:** `L = d xor q`, then `leq(L, n)` for every gate `n` of the window.
- **exists:** the root, over every second variable.
- **restrict:** the root against a seeded random care set (two clauses of three literals). oxidd and biodivine have only the restriction to a cube, so their care-set `restrict` is the algorithm of Coudert and Madre written over the node walk of each crate; CUDD has `Cudd_bddRestrict`.
- **mux collapse:** the root of a mux window, built in the fixed order, and again after one sifting pass. oxidd has `set_var_order` only, so its pass is ours (each variable moved over every level by adjacent swaps, kept at its best level). biodivine has no reordering.
- **1 thread** is the time of the whole set in one thread. **8 managers** is the wall time when 8 threads each run the whole set on their own managers (best of 5 repeats of both).

## Results

Times are milliseconds for the 68 next-state windows or the 80 mux windows of the set, at the load average given. Cap: 65536 nodes per window. "create" is the creation and the drop of the 68 managers (included in the total). "sift" is the mux collapse with one sifting pass.

Small set, 1 thread (load 10):

| Crate | next total | create | build | leq | exists | restrict | mux build | mux sift |
|---|---|---|---|---|---|---|---|---|
| oxidd (bcdd) | 11.1 | 4.5 | 1.1 | 4.4 | 0.3 | 0.7 | 0.6 | 1063 |
| oxidd (bdd, no complement edges) | 12.2 | 5.8 | 1.5 | 3.8 | 0.3 | 0.7 | 0.7 | 1084 |
| biodivine-lib-bdd | 9.4 | 0.1 | 1.5 | 2.5 | 0.1 | 5.2 | 0.9 | n/a |
| cudd-sys | 2.6 | 1.7 | 0.5 | 0.2 | 0.1 | 0.2 | 0.2 | 8.4 |

Large set, 1 thread (best of two runs at load 11 to 57):

| Crate | next total | create | build | leq | exists | restrict | mux build | mux sift |
|---|---|---|---|---|---|---|---|---|
| oxidd (bcdd) | 43 | 3.9 | 4.8 | 30 | 1.4 | 2.8 | 0.9 | 2100 |
| oxidd (bdd) | 41 | 3.9 | 6.9 | 26 | 1.2 | 2.6 | 1.2 | 2170 |
| biodivine-lib-bdd | 154 | 0.4 | 7.7 | 18 | 0.4 | 127 | 2.1 | n/a |
| cudd-sys | 6.9 | 1.8 | 2.6 | 1.3 | 0.6 | 0.6 | 0.4 | 16.5 |

8 concurrent managers, wall time, next-state windows (mux collapse with sifting in brackets): small set at load 10, large set at load 14 to 71. These rows are noisy: the host also ran other jobs, and the large rows of other crates ran at higher load.

| Crate | small set | large set |
|---|---|---|
| oxidd (bcdd) | 69 (1467), of which create 59 | 74 (3035), create 25 |
| biodivine-lib-bdd | 15 (1.6) | 227 (3.7) |
| cudd-sys | 6.7 (19) | 14 (37) |

## The port against CUDD

`craft-bdd` and CUDD (`cudd-sys`, the same C library the port follows) ran the same workloads on the same fixtures, release build, back to back in one session on one host (16 threads, load average 9.9 at the start, other jobs running), cap 65536 nodes, best of 5 repeats. The harness is the one above with an `craft-bdd` backend that references each result as the CUDD backend does. Both give the same results on every window: root sizes 422 and 1946, 173 and 274 `leq` that hold, 9923 and 78119 nodes held, and the same summed size after sifting (1253 and 1945).

Times in milliseconds for the 68 next-state windows or the 80 mux windows at 1 thread ("create" includes the drop of the managers):

| Set | Package | next total | create | build | leq | exists | restrict | mux total | mux build | mux sift |
|---|---|---|---|---|---|---|---|---|---|---|
| small | cudd-sys | 3.8 | 2.4 | 0.7 | 0.3 | 0.2 | 0.2 | 17.9 | 0.3 | 14.7 |
| small | craft-bdd | 1.2 | 0.2 | 0.5 | 0.2 | 0.1 | 0.1 | 6.7 | 0.2 | 6.2 |
| large | cudd-sys | 10.7 | 2.5 | 4.1 | 2.1 | 1.0 | 0.9 | 31.5 | 0.7 | 27.5 |
| large | craft-bdd | 9.3 | 0.7 | 4.4 | 2.2 | 1.0 | 0.9 | 14.4 | 0.4 | 13.6 |

Wall time with 8 managers on 8 threads (next-state windows, mux windows with sifting):

| Set | cudd-sys | craft-bdd |
|---|---|---|
| small | 9.9, 30.5 | 3.6, 19.1 |
| large | 18.9, 52.3 | 14.8, 37.0 |

The port is not slower on any workload except the build on the large set (4.4 against 4.1 ms, 7 %, within the noise of a loaded host; 8.2 against 4.5 ms with 8 managers, where the build time is the maximum over threads on a busy host and the wall time is lower). Creating and dropping a manager is much cheaper in the port (a `Vec` arena, no `malloc` per node chunk). The gain in sifting comes from the same effect: the moves of sifting are a `Vec`.

Nodes, summed over the windows of the small and the large set (after the build, in the manager; for biodivine the sum of the sizes of the standalone values) and the largest manager in one window:

| Crate | small: nodes held | small: peak manager | large: nodes held | large: peak manager |
|---|---|---|---|---|
| oxidd (bcdd) | 9855 | 30617 | 78051 | 61383 |
| oxidd (bdd) | 18376 | 34644 | 146301 | 65536 (cap) |
| biodivine-lib-bdd | 25334 | 761 (largest value) | 158570 | 1959 (largest value) |
| cudd-sys | 9923 | 5110 | 78119 | 11242 |

The peak of oxidd counts garbage that is not collected yet (every `leq` builds an implication), so it is not a measure of the live nodes. All four agree on every result: the same root sizes (complement-edge diagrams 422 and 1946, plain diagrams 578 and 1947), and the same number of `leq` that hold (173 and 274).

## Criteria

| Criterion | oxidd 0.13.0 | biodivine-lib-bdd 0.6.3 | cudd-sys 1.1.2-alpha.2 |
|---|---|---|---|
| Node cap inside an operation | Yes, every operation: the table has a fixed size and a full table returns `OutOfMemory` (checked on a function of 2^n nodes: the cases of 2^18 and 2^22 nodes return `Over` at the cap of 50000). The cap counts garbage that is not collected yet, and a collector thread runs, so a window near the cap can end differently in two runs (3 of 68 windows over a 65536 cap at load 43, none in 12 other runs) | Binary operations only (`binary_op_with_limit`: the result size); not `not`, `ite`, `exists`, `restrict`. Deterministic | `Cudd_bddAndLimit`, `OrLimit`, `IteLimit`, `XnorLimit`, `ExistAbstractLimit` (new nodes in this call); not `xor`, `restrict`, `compose`. Checked: stops at the cap |
| Complement edges | Yes (`bcdd`); also a plain `bdd` | No (`not` copies the diagram) | Yes |
| Explicit reordering | `set_var_order` of the crate `oxidd-reorder` (a given order); no sifting, no dynamic reordering | None | `Cudd_ReduceHeap` (sift and others), automatic reordering off unless enabled |
| Unique table | One per manager, shared by every function; handles are reference counted and `Send` | None: each value stands alone (2.0 to 2.6 times the nodes of a shared table) | One per manager, shared; raw pointers, manual `Cudd_Ref` |
| Time, small set, 1 thread (next / mux sift) | 11.1 / 1063 ms | 9.4 / n/a | 2.6 / 8.4 |
| Time, large set, 1 thread (next / mux sift) | 43 / 2100 ms | 154 / n/a | 6.9 / 16.5 |
| Time, 8 managers, large set (next) | 74 ms | 227 ms | 14 ms |
| Licence by `cargo deny check licenses bans sources` (the `deny.toml` of the repository) | pass (`MIT OR Apache-2.0`) | pass (MIT) | fail: `CC0-1.0` is not on the allow list; the CUDD C code (a BSD style licence) is not seen by `cargo deny` |
| Last release | 0.13.0, 2026-09-28; repository pushed 2026-11-20 | 0.6.3, 2026-02-14; repository pushed 2026-07-05 | 1.1.2-alpha.2, 2025-12-04 (a pre-release; stable 1.1.1, 2025-11-24); repository pushed 2025-12-05 |
| Maintenance | 103 stars, 12 open issues, paper at TACAS 2024 | 27 stars, 12 open issues | 9 stars, 0 open issues, bindings of an old C library |
| Build under `nix develop` | Yes | Yes | Yes with network (the build script runs `curl`, `tar` and autotools); not offline, and `mbx` does not store its build result |
| Transitive crates (features used) | 39 (`manager-index`, `bdd`, `bcdd`, `apply-cache-direct-mapped`; rayon, crossbeam, parking_lot, dashu-int and, at build time, the macro stack `syn`, `quote`, `proc-macro-error`); `oxidd-reorder` adds 2 | 15 (`num-bigint`, `rand`) | 5 (`autotools`, `cc`, `libc`, ...), and a C library fetched at build time |
| Threads and memory per manager | 2 more threads for each manager (a pool worker and a collector), a table sized to the cap at creation: 66 µs per window at 1 thread, 0.9 ms at 8 managers | none; a value allocates when it is built | one manager, no thread; 25 µs per window |
| `unsafe` at the call site | none | none | all calls, raw pointers |

oxidd needs the feature `apply-cache-direct-mapped` for an apply cache (see Findings).

## Findings

- A missing feature costs more than a factor of 10 000: oxidd without `apply-cache-direct-mapped` has no effective cache, and a 134-gate window that takes 1.7 ms with it did not end in 20 s without it. The harness found it by that window.
- The cap of oxidd is a table size. It is exact for live nodes but also counts garbage, so a cap near the live size of a window can end in `Over` or not depending on when the collector ran. A user of oxidd would have to set the cap well above the largest window it accepts, or collect before the final answer, so that the result does not depend on timing.
- Creating a manager is not free for oxidd (2 threads, one table): 66 µs per window at 1 thread, and 0.9 ms per window when 8 managers are made at the same time. For windows of a few hundred nodes this is more than the work. A cleared and reused manager per worker is the use to measure before the decision is final.
- CUDD does the same work in 0.16 ms per window or less, with `leq` and `restrict` that build nothing or little. This is the speed an own implementation or a later switch would have to meet.

## Why truth tables stay at 6 inputs or fewer

A function of 6 inputs or fewer is one 64-bit word. Its `and`, `xor`, cofactor and implication are one or two instructions, with no table and no allocation. The cost of one BDD window, even without any operation, is 25 µs (CUDD) to 66 µs (oxidd) for the manager and thousands of instructions for the first node. The truth tables of `craft-logic` (`tt.rs`) stay the engine for cuts of 6 inputs or fewer, and BDDs are for windows of 7 to about 100 inputs.

## What would change it

- A user that needs many BDD windows in parallel with a shared table across threads (the concurrent manager of `oxidd`) would add a second package; none does now.
- A hermetic and licensed `cudd-sys` would not change the choice: the port is as fast as CUDD (next section) without a C build.
- A function CUDD has and the port lacks (for example ZDDs or decomposition) is ported from CUDD when a user needs it, not written anew.
