---
title: Benchmark corpus
---

## Decision

The RTL benchmark corpus is the PULP benchmark suite (`pulp-platform/eda-benchmarks`): its release package `pulp-benchmarks-v0.1.0.tar.gz`, the RTL-only package of 23 variants of 16 designs, from about 10k to about 100M cells. Each variant brings its file list (`filelist.f`), its Slang options (`yosys-slang.args`), and per technology an SDC (`default.sdc`) and a Yosys script (`yosys.tcl`); the package has ASAP7 only. The package keeps each design's own licence files.

- **Pin.** `nix/pulp-bench.nix` fetches the package by URL and hash (`.#pulp-bench`). `SC_PULP_BENCH` points at the unpacked package in `nix develop .#synth` and `.#ref`; `cargo xtask cache --gcroots --synth` or `--ref` keeps it. The package names its own release (`VERSION`, `v0.1.0`) and source commit (`SOURCE_COMMIT`, `03d3d0ee9331ac1c54a535b5f8b86738bcb9eca2`). Nothing in the repository repeats the version or the hash. A newer release changes the version and hash in the nix file. The git repository is not pinned, because its `setup.sh` fetches with Bender, runs generators and applies patches.
- **Manifest.** `bench/corpus/pulp.toml` is generated from the package by `cargo xtask bench corpus manifest`, and `--check` (also run before every sweep) fails if it differs. Per variant: the id (`design.variant` of `targets.mk`), the design name, description, cell count estimate and clock period of the package README, the top (`targets.mk`), the technologies (a `default.sdc`), the ASAP7 period in ps (`set clk_period`), the Slang options, the black-box memory cells of the Yosys script and the targets that apply. It holds no file list: the files are read from the package.
- **Targets** are separate: `elaborate` (every variant with a file list), `synth` (a Yosys script exists), `full-flow` and `pnr` (an SDC and no memory macro, because the package has no macro views). The manifest marks `full-flow` and `pnr` for 9 variants. Only the elaboration targets run today: `sc-elaborate` (ours) and `yosys-elaborate` (the package's flow as the reference).
- **Results** are tracking only: no expected status, no gate. One JSON file per sweep in `bench/results/corpus/pulp/<target>/<UTC time>-<target>.json`, never rewritten. The fields follow the corpus result schema: identity (sweep, target, variant), versions (our commit and dirty flag, the SHA-256 of `flake.lock`, the package version, commit and store path, the tool version), the outcome (status, error and warning codes with counts, unsupported constructs, slang diagnostic names, the first error), the size (Word IR modules, ops, registers, latches and bytes; for Yosys the cell count of `stat`), the cost (wall time, peak memory) and the machine (hashed host id, CPU, cores, memory, kernel), with the load average before and after every variant.

### Measuring

`cargo xtask bench corpus elaborate [--tool sc|yosys] [--variant ID] [--max-size 5M] [--timeout 1800] [--mem-cap 24]` runs each variant in its own process. `sc` runs `rtl.read` and `synth.elaborate` with the pinned slang worker on the variant's file list: the sources and include directories of `filelist.f`, its defines, the headers that the sources reach by `` `include ``, one compilation unit and the top of the manifest, under the root `PULP`. Our frontend has no form of the package's Slang options (`--compat-mode --compat=vcs --allow-use-before-declare --best-effort-hierarchy` for every variant, and `--ignore-assertions`, `--ignore-initial`, `--ignore-timing`, `--unroll-limit` per variant); they are not applied, and the log lists them. `yosys` runs the package's `make elaborate` (`read_slang`, `hierarchy -check`, `stat`) with Yosys 0.70 in a writable copy of the package under `out/corpus/`.

Each run goes through the hidden `bench corpus measure`, a fresh process that is a child subreaper: every orphan of the tree is re-parented to it. It starts the command in its own process group and reaps every process of the tree as it ends. Every 100 ms it scans `/proc` for its descendants (the slang worker starts its own process group and is still found by its parent) and sums their resident sets. At the time limit (`timeout`) or when the sum is above the memory cap (`memory_cap`) it kills the command's group and every descendant, and scans and kills again until none is left; what is still running when the command ends is killed the same way and counted (`leftover_processes`). A command ended by a signal that the harness did not send, or a Yosys run whose `make` reports `Error 137` (SIGKILL), is a `crash`; a worker failure (`WRK` codes) is `worker_error`. Variants above `--max-size` (by default the 10M, 50M and 100M cell ones) are skipped with a printed reason and listed in the result file.

The memory of a row is `max_rss_mib`: `ru_maxrss` of `getrusage(RUSAGE_CHILDREN)` in the measuring process, the largest resident set of any single process of the tree (for `sc` the elaboration process or the slang worker, whichever is larger). It does not depend on the sampling. `sampled_peak_mib` is the largest sum of the resident sets of the tree in one 100 ms sample, which is what the memory cap compares with; a run shorter than one sample has 0. Each row also records the package's Slang options for the variant and whether the tool applied them (`slang_args_applied`: false for `sc`, true for Yosys).

## Results

The sweep `20261028T182304Z-sc-elaborate` (`bench/results/corpus/pulp/sc-elaborate/`), at commit `b0952978` with a clean tree, time limit 1800 s, memory cap 24 GiB, on a shared 16-core host with 61 GiB of memory and a load average (1 minute) of 48 to 60 from other jobs, so the times are noisy. 20 variants ran; `mempool.mempool` (10M), `mempool.terapool` (50M) and `snitch_cluster.occamy` (100M) were skipped. No reference sweep (`yosys-elaborate`) is recorded. "Ops" is the op count of our Word IR; MiB is `max_rss_mib`. The package's Slang options were not applied (`slang_args_applied` is false in every row).

| Variant | Estimate | `sc` | s | MiB | Ops |
| --- | ---: | --- | ---: | ---: | ---: |
| `ara.default` | 1M | `RTL0117` | 7.8 | 260 | |
| `cheshire.default` | 500k | `RTL0117` | 6.0 | 418 | |
| `cv32e40p.default` | 20k | `RTL0221` | 0.5 | 67 | |
| `cva6.default` | 200k | `RTL0407` | 3.1 | 181 | |
| `cvfpu.fp32_fma` | 10k | ok | 0.7 | 26 | 1079 |
| `cvfpu.full` | 200k | `WRD0104` | 2.7 | 224 | |
| `ibex.minimal` | 20k | ok | 0.5 | 59 | 10017 |
| `ibex.full` | 500k | `RTL0202` | 0.8 | 83 | |
| `ita.default` | 500k | `RTL0302` | 0.3 | 41 | |
| `mempool.minpool` | 1M | `RTL0302` | 1.7 | 165 | |
| `nvdla.top` | 1M | `RTL0401` | 3.6 | 431 | |
| `opope.default` | 500k | `RTL0302` | 0.5 | 81 | |
| `pulp_c910.default` | 1M | `RTL0106` | 14.9 | 737 | |
| `redmule.default` | 5M | `RTL0401` | 5.0 | 341 | |
| `serial_link.default` | 10k | `RTL0106` | 0.8 | 39 | |
| `snitch_cluster.minimal` | 1M | `RTL0302` | 6.4 | 305 | |
| `snitch_cluster.default` | 2M | `RTL0302` | 5.4 | 377 | |
| `snitch_cluster.default_latch` | 2M | `RTL0302` | 2.4 | 385 | |
| `spatz.default` | 2M | `RTL0302` | 4.1 | 273 | |
| `spi_host.default` | 20k | ok | 3.6 | 72 | 215808 |

The `sc` column is `ok` or the first error code. We elaborate 3 of the 20 (status counts: `ok` 3, `error` 17; no `worker_error`, `timeout`, `memory_cap` or `crash`; no process was left over after any run).

Our failures by kind (a variant counts once per kind; the counts are variants):

- Unsupported constructs (`RTL0302`), 7 variants: `hierarchy/hierarchical name` 6, `type/string` 5, `system/$sformat` 5, `expression/string literal` 4, `expression/streaming concatenation` 2, `system/$fopen` 1, `interface/interface instance` 1, `hierarchy/interface port connection` 1.
- Slang errors (`RTL0401`, `RTL0404`, `RTL0407`), 4 variants: `MissingTimeScale` (`nvdla.top`, 444 times, then the error limit), `NoImplicitConversion` (`redmule.default`), `ParameterOnLibraryCell` (an undefined module with parameter overrides: `cva6.default` `instr_tracer`, `nvdla.top` `nv_assert_no_x`). The package reads with Slang's compatibility options, which we do not have.
- Lowering and exchange errors, 7 variants: `RTL0106` (port width of instances of a module with a `parameter type`, `serial_link.default` and `pulp_c910.default`), `RTL0117` (concatenation width, `ara.default` and `cheshire.default`), `RTL0221` (reset branch with an `if` or a loop, `cv32e40p.default` and `pulp_c910.default`), `RTL0256` (`pulp_c910.default`), `RTL0202` (`ibex.full`: two equal constant `assign`s to one `logic` from a generate loop, which IEEE 1800 forbids for a variable [@ieee1800-2023, clause 6.5]).
- Word IR check (`WRD0104`, combinational cycle), 1 variant: `cvfpu.full`.
- Worker errors, timeouts, memory caps and crashes: none. Our runs end within 15 s and 737 MiB, because each stops at its first failing stage.

`spi_host.default` has 215808 ops and 4909 registers for a package estimate of 20k cells; the reason is not yet known.

## What would change it

- A newer package release, a technology directory for sky130 or a synthesis target changes the manifest and adds result files; old result files stay.
- Slang options in our frontend (compatibility mode, ignoring assertions and initial blocks) would let `sc-elaborate` read the variants with the package's own options.
- A corpus that needs more than the release package (generated RTL, our own variants) would need a nix derivation that builds the package from a pinned clone.
