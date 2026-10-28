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

The harness reads `/proc` every 100 ms and sums the resident sets of the process and all its descendants (the slang worker runs in its own process group); the peak is the largest sum or the largest high-water mark of one process. It kills the whole tree at the time limit (`timeout`) or above the memory cap (`memory_cap`). A process that ends without an outcome, or a Yosys run that something outside the harness killed (`make` reports `Error 137`), is a `crash`; a worker failure (`WRK` codes) is `worker_error`. Variants above `--max-size` (by default the 10M, 50M and 100M cell ones) are skipped with a printed reason and listed in the result file.

## Results

The sweeps `20261028T160413Z-sc-elaborate` and `20261028T160435Z-yosys-elaborate` (`bench/results/corpus/pulp/`), both at commit `1aaf3836`, time limit 1800 s, memory cap 24 GiB, on a shared 16-core host with 61 GiB of memory. The load average (1 minute) was 13 to 16 during our sweep and 13 to 151 during the Yosys sweep, so the Yosys times of the large variants are not comparable between runs. 20 variants ran; `mempool.mempool` (10M), `mempool.terapool` (50M) and `snitch_cluster.occamy` (100M) were skipped. "Ops" is the op count of our Word IR, "cells" the cell count of the Yosys `stat` after `hierarchy` (word-level cells, before any mapping).

| Variant | Estimate | `sc` | s | MiB | Ops | Yosys | s | MiB | Cells |
| --- | ---: | --- | ---: | ---: | ---: | --- | ---: | ---: | ---: |
| `ara.default` | 1M | `RTL0117` | 0.8 | 217 | | ok | 42.8 | 1652 | 388437 |
| `cheshire.default` | 500k | `RTL0117` | 1.2 | 373 | | ok | 6.4 | 756 | 173987 |
| `cv32e40p.default` | 20k | `RTL0221` | 0.2 | 29 | | ok | 0.2 | 68 | 8430 |
| `cva6.default` | 200k | `RTL0407` | 0.5 | 185 | | ok | 3.0 | 363 | 54575 |
| `cvfpu.fp32_fma` | 10k | ok | 0.1 | 15 | 1079 | ok | 0.1 | 3 | 704 |
| `cvfpu.full` | 200k | `WRD0104` | 1.0 | 178 | | ok | 2.1 | 353 | 64719 |
| `ibex.minimal` | 20k | ok | 0.2 | 27 | 10017 | ok | 0.2 | 63 | 5519 |
| `ibex.full` | 500k | `RTL0202` | 0.3 | 40 | | ok | 0.7 | 143 | 32161 |
| `ita.default` | 500k | `RTL0302` | 0.1 | 15 | | ok | 1.3 | 211 | 35683 |
| `mempool.minpool` | 1M | `RTL0302` | 0.4 | 122 | | ok | 544.2 | 1239 | 271660 |
| `nvdla.top` | 1M | `RTL0401` | 1.1 | 383 | | ok | 52.6 | 1466 | 220189 |
| `opope.default` | 500k | `RTL0302` | 0.2 | 28 | | ok | 34.5 | 626 | 133113 |
| `pulp_c910.default` | 1M | `RTL0106` | 5.6 | 791 | | ok | 147.6 | 1727 | 451042 |
| `redmule.default` | 5M | `RTL0401` | 1.6 | 351 | | ok | 188.1 | 6856 | 1807290 |
| `serial_link.default` | 10k | `RTL0106` | 0.2 | 25 | | ok | 0.4 | 41 | 1816 |
| `snitch_cluster.minimal` | 1M | `RTL0302` | 1.3 | 276 | | ok | 399.0 | 994 | 132397 |
| `snitch_cluster.default` | 2M | `RTL0302` | 1.4 | 308 | | killed | 1789.2 | 3075 | |
| `snitch_cluster.default_latch` | 2M | `RTL0302` | 1.1 | 416 | | timeout | 1800.2 | 3117 | |
| `spatz.default` | 2M | `RTL0302` | 0.8 | 226 | | ok | 1057.8 | 3604 | 552730 |
| `spi_host.default` | 20k | ok | 0.7 | 50 | 215808 | ok | 0.8 | 58 | 2327 |

The `sc` column is `ok` or the first error code. Yosys elaborates 18 of the 20; `snitch_cluster.default` was killed by SIGKILL from outside the harness after 1789 s at a load average of 121 (recorded as `error` with exit code 2 of `make`, before the `crash` rule), and `snitch_cluster.default_latch` reached the time limit at a load average of 151. We elaborate 3 of the 20. Every variant that we elaborate, Yosys elaborates too.

Our failures by kind (a variant counts once per kind; the counts are variants):

- Unsupported constructs (`RTL0302`), 7 variants: `hierarchy/hierarchical name` 6, `type/string` 5, `system/$sformat` 5, `expression/string literal` 4, `expression/streaming concatenation` 2, `system/$fopen` 1, `interface/interface instance` 1, `hierarchy/interface port connection` 1.
- Slang errors (`RTL0401`, `RTL0404`, `RTL0407`), 4 variants: `MissingTimeScale` (`nvdla.top`, 444 times, then the error limit), `NoImplicitConversion` (`redmule.default`), `ParameterOnLibraryCell` (an undefined module with parameter overrides: `cva6.default` `instr_tracer`, `nvdla.top` `nv_assert_no_x`). The package reads with Slang's compatibility options, which we do not have.
- Lowering and exchange errors, 7 variants: `RTL0106` (port width of instances of a module with a `parameter type`, `serial_link.default` and `pulp_c910.default`), `RTL0117` (concatenation width, `ara.default` and `cheshire.default`), `RTL0221` (reset branch with an `if` or a loop, `cv32e40p.default` and `pulp_c910.default`), `RTL0256` (`pulp_c910.default`), `RTL0202` (`ibex.full`: two equal constant `assign`s to one `logic` from a generate loop, which IEEE 1800 forbids for a variable [@ieee1800-2023, clause 6.5]).
- Word IR check (`WRD0104`, combinational cycle), 1 variant: `cvfpu.full`.
- Worker errors, timeouts and memory caps: none. Our runs end within 6 s and 791 MiB, because each stops at its first failing stage.

On the variants that both elaborate, our op count and the Yosys cell count are not the same measure: `ibex.minimal` has 10017 ops against 5519 cells, and `spi_host.default` 215808 ops (4909 registers) against 2327 cells. Yosys keeps memories as memory cells and counts a multi-bit flop as one cell; the reason for the factor of 93 on `spi_host.default` is not yet known.

## What would change it

- A newer package release, a technology directory for sky130 or a synthesis target changes the manifest and adds result files; old result files stay.
- Slang options in our frontend (compatibility mode, ignoring assertions and initial blocks) would let `sc-elaborate` read the variants with the package's own options.
- A corpus that needs more than the release package (generated RTL, our own variants) would need a nix derivation that builds the package from a pinned clone.
