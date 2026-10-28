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

`cargo xtask bench corpus elaborate [--tool sc|yosys] [--variant ID] [--max-size 5M] [--timeout 1800] [--mem-cap 24] [--no-slang-options]` runs each variant in its own process. `sc` runs `rtl.read` and `synth.elaborate` with the pinned slang worker on the variant's file list: the sources and include directories of `filelist.f`, its defines, the headers that the sources reach by `` `include ``, one compilation unit and the top of the manifest, under the root `PULP`. It also passes the variant's own Slang options, which are `--compat-mode --compat=vcs --allow-use-before-declare --best-effort-hierarchy` for every variant (`common/yosys.tcl`, checked on every run to still pass them) and, per variant, some of `--ignore-assertions`, `--ignore-initial`, `--ignore-timing` and `--unroll-limit=N` (`yosys-slang.args`). Each becomes a knob of `synth.elaborate`, or is logged with the reason it needs none (`rtl-frontend`, "Slang options"); an option the harness does not know stops the sweep. The harness also sets `frontend.default_timescale = 1ns/1ns`, because `read_slang` gives that time scale when none is given [@sv-elab]. `--no-slang-options` reads the variants without any of this, as the baseline (`slang_args_applied` is false in its rows). `yosys` runs the package's `make elaborate` (`read_slang`, `hierarchy -check`, `stat`) with Yosys 0.70 in a writable copy of the package under `out/corpus/`.

Each run goes through the hidden `bench corpus measure`, a fresh process that is a child subreaper: every orphan of the tree is re-parented to it. It starts the command in its own process group and reaps every process of the tree as it ends. Every 100 ms it scans `/proc` for its descendants (the slang worker starts its own process group and is still found by its parent) and sums their resident sets. At the time limit (`timeout`) or when the sum is above the memory cap (`memory_cap`) it kills the command's group and every descendant, and scans and kills again until none is left; what is still running when the command ends is killed the same way and counted (`leftover_processes`). A command ended by a signal that the harness did not send, or a Yosys run whose `make` reports `Error 137` (SIGKILL), is a `crash`; a worker failure (`WRK` codes) is `worker_error`. Variants above `--max-size` (by default the 10M, 50M and 100M cell ones) are skipped with a printed reason and listed in the result file.

The memory of a row is `max_rss_mib`: `ru_maxrss` of `getrusage(RUSAGE_CHILDREN)` in the measuring process, the largest resident set of any single process of the tree (for `sc` the elaboration process or the slang worker, whichever is larger). It does not depend on the sampling. `sampled_peak_mib` is the largest sum of the resident sets of the tree in one 100 ms sample, which is what the memory cap compares with; a run shorter than one sample has 0. Each row also records the Slang options of the variant and whether the tool applied them with those of the package (`slang_args_applied`), and the SHA-256 of the encoded Word IR (`sha256`), which is equal for two runs of one variant.

## Results

The sweep `20261028T220023Z-sc-elaborate` (`bench/results/corpus/pulp/sc-elaborate/`) reads every variant with its Slang options. Its baseline, `20261028T220647Z-sc-elaborate`, is the same command with `--no-slang-options` (`slang_args_applied` is false in every row). Both ran at the commit named in the file with a clean tree (the baseline on the commit that holds the first result file), with time limit 1800 s and memory cap 24 GiB, on a shared 16-core host with 61 GiB of memory and a load average (1 minute) of 75 to 86 for the first and 65 to 83 for the baseline, from other jobs, so the times are noisy. 20 variants ran in each; `mempool.mempool` (10M), `mempool.terapool` (50M) and `snitch_cluster.occamy` (100M) were skipped. No reference sweep (`yosys-elaborate`) is recorded. "Ops" is the op count of our Word IR; MiB is `max_rss_mib`, and s and MiB are of the sweep with options. The `sc` columns are `ok` or the first error code.

| Variant | Estimate | Baseline | With options | s | MiB | Ops |
| --- | ---: | --- | --- | ---: | ---: | ---: |
| `ara.default` | 1M | `RTL0401` | `RTL0256` | 43.1 | 492 | |
| `cheshire.default` | 500k | `RTL0407` | `RTL0407` | 11.3 | 425 | |
| `cv32e40p.default` | 20k | `RTL0221` | `RTL0221` | 0.8 | 67 | |
| `cva6.default` | 200k | `RTL0407` | `RTL0407` | 3.2 | 194 | |
| `cvfpu.fp32_fma` | 10k | ok | ok | 0.4 | 35 | 1072 |
| `cvfpu.full` | 200k | ok | ok | 5.3 | 216 | 74072 |
| `ibex.minimal` | 20k | ok | ok | 1.6 | 50 | 9943 |
| `ibex.full` | 500k | `RTL0202` | `RTL0202` | 1.1 | 79 | |
| `ita.default` | 500k | `RTL0302` | `RTL0302` | 0.5 | 39 | |
| `mempool.minpool` | 1M | `RTL0302` | `RTL0302` | 3.2 | 162 | |
| `nvdla.top` | 1M | `RTL0401` | `RTL0407` | 10.5 | 394 | |
| `opope.default` | 500k | `RTL0302` | `RTL0302` | 1.0 | 81 | |
| `pulp_c910.default` | 1M | `RTL0221` | `RTL0221` | 31.6 | 724 | |
| `redmule.default` | 5M | `RTL0401` | `RTL0302` | 5.7 | 430 | |
| `serial_link.default` | 10k | ok | ok | 0.8 | 37 | 61920 |
| `snitch_cluster.minimal` | 1M | `RTL0302` | `RTL0302` | 4.3 | 301 | |
| `snitch_cluster.default` | 2M | `RTL0302` | `RTL0302` | 5.9 | 370 | |
| `snitch_cluster.default_latch` | 2M | `RTL0302` | `RTL0302` | 6.2 | 375 | |
| `spatz.default` | 2M | `RTL0302` | `RTL0302` | 2.8 | 258 | |
| `spi_host.default` | 20k | ok | ok | 3.7 | 69 | 215808 |

Both sweeps elaborate 5 of the 20 (status counts: `ok` 5, `error` 15; no `worker_error`, `timeout`, `memory_cap` or `crash`; no process was left over after any run). The five Word IRs are byte-identical with and without the options and over two runs of the sweep with options (same SHA-256 in the three runs). The earlier table of this page, from before several fixes of the lowering, had 3 `ok`; the baseline is the fair comparison for the options.

The options change the first error of three variants:

- `ara.default`: `NoImplicitConversion` (`'bit[0:0]'` to `vew_e`, 3 times) is gone with `compat = vcs`. The first error is now `RTL0256`, a select above a select with a computed start, which the lowering does not handle.
- `nvdla.top`: `MissingTimeScale` (444 times, then the error limit) is gone with the default time scale. The first error is now `RTL0407`, `ParameterOnLibraryCell` on the undefined module `nv_assert_no_x` (an assertion checker that the RTL instantiates with parameters).
- `redmule.default`: `NoImplicitConversion` (`'int unsigned'` to `fp_format_e`, 2 times) is gone with `compat = vcs`. The first error is now `RTL0302`, a hierarchical name (851 times); the same variant has streaming concatenations and an interface instance behind it.

Other effects of the options, with the first error unchanged: `cheshire.default` loses `NoImplicitConversion` and `UsedBeforeDeclared` (its first error stays `ParameterOnLibraryCell` on `instr_tracer`, as for `cva6.default`). The options in the package for `mempool.minpool` (`--ignore-assertions --ignore-initial`) change nothing: the `$fopen` and `$sformat` it still reports are in `always_ff` blocks inside `// pragma translate_off` regions of `mempool_cc.sv` and `mempool_dma.sv`, which `read_slang` skips by default [@sv-elab] and our frontend reads. `pulp_c910.default` with `--ignore-timing` reads `assign # 0.1` as an ignored delay, with or without the option. `ibex.full` is not helped by compat mode: the two equal constant `assign`s to one `logic` are `RTL0202` of the lowering, and slang's `vcs` mode does not relax its check of continuous assignments to a variable (only `--compat=all` does, in the analysis that the worker does not run) [@slang-docs]. A reference run of Yosys 0.70 (`--tool yosys`, not recorded) elaborates `ibex.full`, `nvdla.top`, `redmule.default`, `mempool.minpool` and `pulp_c910.default` without an error.

Our failures with the options, by kind (a variant counts once per kind; the counts are variants):

- Unsupported constructs (`RTL0302`), 8 variants: `hierarchy/hierarchical name` 7, `type/string` 5, `system/$sformat` 5, `expression/string literal` 4, `expression/streaming concatenation` 3, `hierarchy/interface port connection` 2, `interface/interface instance` 2, `system/$fopen` 1.
- Slang errors (`RTL0407`), 3 variants, all `ParameterOnLibraryCell` (an undefined module with parameter overrides: `cheshire.default` and `cva6.default` `instr_tracer`, `nvdla.top` `nv_assert_no_x`). Without the options there were also `MissingTimeScale` 1, `NoImplicitConversion` 3 and `UsedBeforeDeclared` 1.
- Lowering errors, 5 variants: `RTL0221` (reset branch with an `if` or a loop, `cv32e40p.default` and `pulp_c910.default`), `RTL0256` (`ara.default`, `pulp_c910.default`), `RTL0202` (`ibex.full`: two equal constant `assign`s to one `logic` from a generate loop, which IEEE 1800 forbids for a variable [@ieee1800-2023, clause 6.5]).
- Worker errors, timeouts, memory caps and crashes: none. Our runs end within 44 s and 724 MiB, because each stops at its first failing stage.

`spi_host.default` has 215808 ops and 4909 registers for a package estimate of 20k cells; the reason is not yet known.

## What would change it

- A newer package release, a technology directory for sky130 or a synthesis target changes the manifest and adds result files; old result files stay.
- The comment regions that `read_slang` skips by default (`translate_off` and the like) and its `SYNTHESIS` define, which the sweep does not give our frontend, would clear the `$fopen` and `$sformat` of `mempool.minpool` and could change other variants.
- A corpus that needs more than the release package (generated RTL, our own variants) would need a nix derivation that builds the package from a pinned clone.
