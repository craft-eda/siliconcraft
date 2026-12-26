---
title: BDD package
description: The BDD crate behind the one BDD facility of the workspace, the windows and workloads that chose it, and what would change the choice.
---

## Decision

Recommended: `oxidd` (the complement-edge diagram, `oxidd::bcdd`), wrapped by one layer-2 crate `sc-bdd`. Only `sc-bdd` depends on it; the crate and its family (`oxidd-*`) are banned elsewhere in `deny.toml`. This is a draft: the lead decides from the table below.

- **Why oxidd.** It is the only candidate that has all of: a shared unique table per manager, complement edges, a node cap that fails inside every operation, an explicit and caller driven order change (`oxidd_reorder::set_var_order`), pure Rust, a licence that passes `cargo deny` as it is, and a release in the last three months [@oxidd-tacas24; @oxidd-repo].
- **What it costs.** It is 4 to 6 times slower than CUDD on the next-state windows (still under one millisecond per window), it has no sifting (a pass on `set_var_order` is 100 times slower than the one of CUDD), no cheap `leq` (the implication is built), no care-set `restrict`, and it starts two threads for each manager. Its node cap counts nodes that are garbage but not collected yet, so a window near the cap can end differently on a loaded host (see "Findings").
- **The fastest crate is not recommended.** `cudd-sys` is the fastest on every workload [@cudd-sys-repo]. Its build script downloads the CUDD tarball with `curl`, unpacks it with `tar` and builds it with autotools, so the crate does not build offline or in a sandbox. Its crate licence (CC0-1.0) is not on the allow list of `deny.toml`, the C code is invisible to `cargo deny`, and the latest crate is a pre-release. The handles are raw pointers with manual reference counts.
- **The smallest crate does not fit the workloads.** `biodivine-lib-bdd` is pure Rust with 15 crates in its tree [@biodivine-lib-bdd-repo]. Its values stand alone (no shared table, so a window holds 2 to 2.6 times the nodes), it has no reordering, no care-set `restrict` (written by us it costs 127 ms on the large windows, against 3 ms for oxidd), and only the binary operations take a size limit.

## Inputs

The comparison ran at commit `d7e4f8b1702c00f0acb0f9e172786265857a1c14` (base of the branch that holds the harness `bddcmp/` and the fixtures `bddcmp/fixtures/`), on a host with 8 cores and 16 threads that other jobs shared (the load average is given for each row), release build, one fresh manager per window.

Fixtures are `.aag` windows of the Bit IR after the Word passes of the stage `lower`, written by the ignored test `bdd_fixtures` of `sc-synth` from the Word IR text of `io.write_word`:

| Set | Source | Licence | Next-state windows | Mux windows |
|---|---|---|---|---|
| ibex | `ibex-small` configuration of Ibex (`bench/frontend/ibex.toml`), 1894 flops, 83 without an enable | Apache-2.0 | 28 | 40 |
| cva6 | `cva6.default` (with its macro views), 31250 flops, 19766 without an enable | SHL-0.51 | 40 of 12516 | 40 of 22094 |

- A next-state window is the data cone of a flop without an enable, cut at a depth of 8 levels (small set) or 14 levels (large set). The cut nodes and the flop output `q` are free inputs. At least 8 gates and at most 48 (small) or 96 (large) inputs.
- A mux window is a tree of at least 3 levels of 2:1 multiplexers (`s&x | !s&y`), followed through the data operands up to 5 levels (small) or 7 levels (large). Selects and other operands are free inputs.
- Windows are picked at a fixed stride, so a run is the same each time. Small set: 68 next-state and 80 mux windows, up to 43 inputs and 157 gates (next) and 38 inputs and 93 gates (mux). Large set: 68 and 80 windows, up to 88 inputs and 295 gates (next), 39 inputs and 141 gates (mux). The largest root BDD has 422 (small) and 1946 (large) nodes.
- Stored data and its licences are in `data-sources.toml` (`bddcmp/fixtures/**`: Apache-2.0 AND SHL-0.51). No RTL text is stored.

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

## API for the wrapper

| Need | oxidd | biodivine-lib-bdd | cudd-sys |
|---|---|---|---|
| `ite` | `f.ite(&g, &h)` | `Bdd::if_then_else(&a, &b, &c)` | `Cudd_bddIte`, `Cudd_bddIteLimit` |
| `cofactor` by a variable | none by a variable: `cofactors()` gives the children of the root node; a variable is restricted by `restrict` with a literal | `var_restrict(var, value)` | `Cudd_Cofactor(f, literal)` |
| `compose` | `FunctionSubst::substitute` with a substitution built first (parallel) | `substitute(var, &g)` | `Cudd_bddCompose(f, g, var)` |
| Node walk (var, then, else, complement) | in a closure `with_manager_shared(\|manager, edge\| ...)` with higher-ranked lifetimes; the level of a node and `level_to_var`, the children by `children()`, the complement by the edge tag | plain: `root_pointer`, `var_of`, `low_link_of`, `high_link_of`; no sub-diagram as a value (a node below the root needs a copy) | `Cudd_T`, `Cudd_E`, `Cudd_NodeReadIndex`, the complement bit of the pointer by hand |
| `ones_fraction` | `sat_count(vars, &mut cache)` over `f64`, divided by 2^n | `cardinality()` as `f64`, divided by 2^n | `Cudd_CountMinterm(f, n)`, divided by 2^n |
| `leq(a, b)` | none that does not build: `a.imp(&b) == one` | `check_binary_op` (a dry run that builds nothing) | `Cudd_bddLeq` (builds nothing) |
| `restrict(f, care)` | only to a cube | only to a cube | `Cudd_bddRestrict` |

A `Bdd` that is `Copy` (the interface of `sc-bdd`) is natural for CUDD pointers only. For oxidd the wrapper keeps the reference counted functions in a vector of the manager and hands out indices; `clear` drops the vector and runs `gc`. Whether a manager can be reused instead of made again (no thread start, no table allocation) is still to measure; the figures above make a fresh manager for each window.

## Findings

- A missing feature costs more than a factor of 10 000: oxidd without `apply-cache-direct-mapped` has no effective cache, and a 134-gate window that takes 1.7 ms with it did not end in 20 s without it. The harness found it by that window.
- The cap of oxidd is a table size. It is exact for live nodes but also counts garbage, so a cap near the live size of a window can end in `Over` or not depending on when the collector ran. `sc-bdd` must set the cap well above the largest window it accepts, or collect before the final answer, so that the result does not depend on timing.
- Creating a manager is not free for oxidd (2 threads, one table): 66 µs per window at 1 thread, and 0.9 ms per window when 8 managers are made at the same time. For windows of a few hundred nodes this is more than the work. A cleared and reused manager per worker is the use to measure before the decision is final.
- CUDD does the same work in 0.16 ms per window or less, with `leq` and `restrict` that build nothing or little. This is the speed an own implementation or a later switch would have to meet.

## Why truth tables stay at 6 inputs or fewer

A function of 6 inputs or fewer is one 64-bit word. Its `and`, `xor`, cofactor and implication are one or two instructions, with no table and no allocation. The cost of one BDD window, even without any operation, is 25 µs (CUDD) to 66 µs (oxidd) for the manager and thousands of instructions for the first node. The truth tables of `sc-logic` (`tt.rs`) stay the engine for cuts of 6 inputs or fewer, and BDDs are for windows of 7 to about 100 inputs.

## What would change it

- A deterministic cap that oxidd cannot give (the same window ending in `Over` in one run and not in the next at the cap that `sc-bdd` uses) would make biodivine the choice for the clock gating search (no reordering, an own `restrict`), or an own small package.
- A build of the CUDD C code that is hermetic (a source pinned in `nix/`, a licence line for CC0-1.0 and for CUDD in `deny.toml` and `data-sources.toml`) would make `cudd-sys` the choice: it is 4 to 6 times faster on the next-state windows, has sifting and builds nothing for `leq`.
- A need of sifting on more than a few windows (BO12 on the whole design) would move the choice to CUDD or to a sifting of our own on oxidd that is faster than the one measured (13 to 26 ms per window).
- A cleared oxidd manager that costs less than a fresh one would remove most of the per-window cost; one that does not would move the small windows to biodivine.
