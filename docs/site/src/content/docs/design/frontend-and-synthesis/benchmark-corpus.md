---
title: Benchmark corpus
---

## Decision

The RTL benchmark corpus is the PULP benchmark suite (`pulp-platform/eda-benchmarks`), release package `pulp-benchmarks-v0.1.0.tar.gz`: 23 variants of 16 designs, from about 10k to about 100M cells. Each variant brings its file list (`filelist.f`), its Slang options (`yosys-slang.args`), and per technology an SDC (`default.sdc`) and a Yosys script (`yosys.tcl`); the package has ASAP7 only.

- **Pin.** `nix/pulp-bench.nix` fetches the package by URL and hash (`.#pulp-bench`). `SC_PULP_BENCH` points at it in `nix develop .#synth` and `.#ref`; `cargo xtask cache --gcroots --synth` or `--ref` keeps it. The package names its release (`VERSION`) and source commit (`SOURCE_COMMIT`).
- **Manifest.** `bench/corpus/pulp.toml` is generated from the package by `cargo xtask bench corpus manifest`; `--check`, also run before every sweep, fails if it differs. Per variant: id, design, description, cell estimate, clock period, top, technologies, Slang options, black-box memory cells and targets.
- **Targets.** `elaborate` (every variant), `synth` (a Yosys script exists), `full-flow` and `pnr` (an SDC and no memory macro; 9 variants). `sc-elaborate`, `yosys-elaborate` and `sc-synth-sky130` run.
- **Results** are tracking only: no expected status, no gate. One JSON file per sweep in `bench/results/corpus/pulp/<target>/<UTC time>-<target>.json`, never rewritten, with identity, versions, outcome, size, cost and machine fields. The load average is recorded with every result and read when results are compared. Results stay in this repository while all inputs are open; a corpus with commercial PDKs is never published, because PDK and cell names are under NDA.

### Measuring

`cargo xtask bench corpus elaborate [--tool sc|yosys] [--variant ID] [--max-size 5M] [--timeout 1800] [--mem-cap 24]` runs each variant in its own process. `sc` runs `rtl.read` and `synth.elaborate` with the pinned slang worker on the variant's file list and top, with the variant's Slang options as knobs of `synth.elaborate`; an option the harness does not know stops the sweep. `yosys` runs the package's `make elaborate` with Yosys 0.70.

`bench corpus measure` runs the command as a child subreaper, kills the whole process tree at the time limit or the memory cap, and records a signal it did not send as `crash` and a worker failure as `worker_error`. `max_rss_mib` is the largest resident set of one process of the tree (`getrusage(RUSAGE_CHILDREN)`); `sampled_peak_mib` is the largest sum over the tree in one 100 ms sample, which the cap compares with. `sha256` is the hash of the encoded Word IR.

## Results

Sweep `20261030T193016Z-sc-elaborate`, commit `e568dd62`, time limit 1800 s, memory cap 24 GiB, shared 16-core host with 61 GiB, load average 74 to 147. Skipped by size: `mempool.mempool`, `mempool.terapool`, `snitch_cluster.occamy`. Status is `ok` or the first error code; MiB is `max_rss_mib`, Ops are Word IR ops.

| Variant | Estimate | Status | s | MiB | Ops |
| --- | ---: | --- | ---: | ---: | ---: |
| `ara.default` | 1M | ok | 93.5 | 1087 | 4857198 |
| `cheshire.default` | 500k | ok | 55.7 | 965 | 4225889 |
| `cv32e40p.default` | 20k | ok | 1.5 | 63 | 50113 |
| `cva6.default` | 200k | ok | 28.7 | 455 | 2415003 |
| `cvfpu.fp32_fma` | 10k | ok | 0.8 | 35 | 1056 |
| `cvfpu.full` | 200k | ok | 4.6 | 225 | 82092 |
| `ibex.minimal` | 20k | ok | 0.9 | 59 | 9806 |
| `ibex.full` | 500k | ok | 1.7 | 87 | 32219 |
| `ita.default` | 500k | ok | 15.5 | 333 | 1311495 |
| `mempool.minpool` | 1M | ok | 12.1 | 212 | 703818 |
| `nvdla.top` | 1M | ok | 5.4 | 429 | 134526 |
| `opope.default` | 500k | ok | 1.2 | 85 | 19488 |
| `pulp_c910.default` | 1M | ok | 17.1 | 747 | 426670 |
| `redmule.default` | 5M | ok | 37.9 | 820 | 1165307 |
| `serial_link.default` | 10k | ok | 1.4 | 37 | 62032 |
| `snitch_cluster.minimal` | 1M | ok | 67.3 | 785 | 4233216 |
| `snitch_cluster.default` | 2M | ok | 44.5 | 822 | 4260336 |
| `snitch_cluster.default_latch` | 2M | ok | 61.5 | 787 | 4260413 |
| `spatz.default` | 2M | ok | 34.9 | 565 | 3286367 |
| `spi_host.default` | 20k | ok | 1.1 | 72 | 216084 |

20 of 20 elaborate. No `worker_error`, `timeout`, `memory_cap` or `crash`.

## Synthesis

`cargo xtask bench corpus synth [--variant ID] [--max-size 5M] [--cpu-limit 1800] [--mem-cap GIB] [--jobs N]` takes each variant through our flow with the sky130 HD library, the `dont_use` list of `bench/reference/synth.toml` and the Slang options as knobs: `lib.load`, `rtl.read`, `synth.elaborate`, `synth.lower`, `synth.logic_opt`, `io.read_sdc`, `synth.map`, `synth.insert_ties`, `synth.check`, `io.write_verilog`. Each step is one `sc run --from S --to S` that resumes from the run of the step before, under `bench corpus measure`, so every step has its wall time, CPU time and peak memory.

The constraint file is the `asap7/default.sdc` of the variant (the package has no other). Its `set_driving_cell` names `INVx1_ASAP7_75t_R`, which the sky130 library does not have; `io.read_sdc` accepts the name without a diagnostic and `synth.map` does not use driving cells, so the cell name and `set_load 1.0` (in the ASAP7 library unit) have no effect on the netlist.

The limit of a variant is CPU time: the sum over its steps of the user and system time of every process of the tree (`--cpu-limit`, default 1800 s). The wall time limit is 4 times that, as a backstop. The step that reaches a limit is killed and recorded as `timeout` with the limit that was reached; a step that would start with the budget spent is recorded as `timeout` and not started. The memory cap applies to each step; it defaults to the memory of the host divided by `--jobs`, and the command refuses a `--mem-cap` with `--jobs` times it above the memory of the host. The first failing step ends the variant. A failure of the harness itself (file list, constraint file, process measurement, netlist) is a failed row of its step, not an error of the sweep. Cells, flops and area are those of the written netlist with every module instance counted. The result file is `bench/results/corpus/pulp/sc-synth-sky130/<UTC time>-sc-synth-sky130.json`.

Sweep `20261031T022114Z-sc-synth-sky130`, commit `3cabfb19` (working tree with the harness), CPU limit 1800 s and wall limit 7200 s per variant, memory cap 10 GiB per step, 6 variants at a time on a shared 8-core, 16-thread host with 62 GiB, load average 5 to 239. Skipped by size: `mempool.mempool`, `mempool.terapool`, `snitch_cluster.occamy`. Wall seconds depend on the load; CPU seconds do not. MiB is the largest resident set of one process of any step.

| Variant | Estimate | Result | Cells | Flops | Area (um2) | Wall s | CPU s | MiB |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `ara.default` | 1M | `opt` CPU limit |  |  |  | 2316 | 1801 | 2704 |
| `cheshire.default` | 500k | `opt` CPU limit |  |  |  | 4940 | 1801 | 2972 |
| `cv32e40p.default` | 20k | `map` `SYN0405` |  |  |  | 3580 | 329 | 333 |
| `cva6.default` | 200k | `opt` CPU limit |  |  |  | 4946 | 1801 | 2359 |
| `cvfpu.fp32_fma` | 10k | `map` `SYN0405` |  |  |  | 270 | 41 | 139 |
| `cvfpu.full` | 200k | `opt` CPU limit |  |  |  | 5580 | 1801 | 515 |
| `ibex.minimal` | 20k | ok | 17642 | 2050 | 135452 | 1482 | 129 | 338 |
| `ibex.full` | 500k | `opt` wall limit |  |  |  | 7201 | 1269 | 474 |
| `ita.default` | 500k | `opt` CPU limit |  |  |  | 3264 | 1801 | 1019 |
| `mempool.minpool` | 1M | `opt` wall limit |  |  |  | 7201 | 1306 | 696 |
| `nvdla.top` | 1M | `opt` CPU limit |  |  |  | 2387 | 1800 | 866 |
| `opope.default` | 500k | `map` `SYN0405` |  |  |  | 6929 | 1350 | 481 |
| `pulp_c910.default` | 1M | `opt` CPU limit |  |  |  | 1552 | 1800 | 1021 |
| `redmule.default` | 5M | `opt` CPU limit |  |  |  | 2409 | 1801 | 3329 |
| `serial_link.default` | 10k | ok | 11513 | 2490 | 112196 | 710 | 58 | 490 |
| `snitch_cluster.minimal` | 1M | `opt` CPU limit |  |  |  | 2024 | 1801 | 2489 |
| `snitch_cluster.default` | 2M | `opt` CPU limit |  |  |  | 1847 | 1801 | 2440 |
| `snitch_cluster.default_latch` | 2M | `opt` CPU limit |  |  |  | 1863 | 1801 | 2289 |
| `spatz.default` | 2M | `opt` CPU limit |  |  |  | 1729 | 1800 | 1536 |
| `spi_host.default` | 20k | `check` CPU limit |  |  |  | 3623 | 1801 | 720 |

2 of 20 variants reach a netlist, 3 stop in `synth.map`, 14 reach a limit in `synth.logic_opt` (2 of them the wall limit, with 1269 and 1286 CPU s) and 1 spends the last of its CPU budget in `synth.check`; no variant hits the memory cap. Variants that time out have no later step measured.

- `synth.logic_opt` does not finish within the CPU limit for 14 variants (CPU time in the step 1268 to 1796 s); `spi_host.default` finishes it after 1457 s and runs out of budget in `synth.check`.
- `SYN0405` in `synth.map`: no usable cell for a two-input cut (`0x2` and `0x4`, a function with one inverted input, and `0x9`, an XNOR), though `and2b_1`, `nor2b_1` and `xnor2_1` are in the library: `cv32e40p.default` (module `cv32e40p_alu`), `cvfpu.fp32_fma` (module `fpnew_fma`) and `opope.default` (module `opope_sdotp`).

## What would change it

- A newer package release, a sky130 technology directory or a synthesis target changes the manifest and adds result files.
- A corpus that needs more than the release package (generated RTL, our own variants) needs a nix derivation that builds the package from a pinned clone.
