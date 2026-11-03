---
title: Benchmark corpus
---

## Decision

The RTL benchmark corpus is the PULP benchmark suite (`pulp-platform/eda-benchmarks`), release package `pulp-benchmarks-v0.1.0.tar.gz`: 23 variants of 16 designs, from about 10k to about 100M cells. Each variant brings its file list (`filelist.f`), its Slang options (`yosys-slang.args`), and per technology an SDC (`default.sdc`) and a Yosys script (`yosys.tcl`); the package has ASAP7 only.

- **Pin.** `nix/pulp-bench.nix` fetches the package by URL and hash (`.#pulp-bench`). `SC_PULP_BENCH` points at it in `nix develop .#synth` and `.#ref`; `cargo xtask cache --gcroots --synth` or `--ref` keeps it. The package names its release (`VERSION`) and source commit (`SOURCE_COMMIT`).
- **Manifest.** `bench/corpus/pulp.toml` is generated from the package by `cargo xtask bench corpus manifest`; `--check`, also run before every sweep, fails if it differs. Per variant: id, design, description, cell estimate, clock period, top, technologies, Slang options, black-box memory cells and targets.
- **Targets.** `elaborate` (every variant), `synth` (a Yosys script exists), `full-flow` and `pnr` (an SDC and no memory macro; 9 variants). `sc-elaborate`, `yosys-elaborate` and `sc-synth-sky130` run.
- **Results** are tracking only: no expected status, no gate. One JSON file per sweep named `<UTC time>-<target>.json`, never rewritten, written to `target/bench/corpus/pulp/<target>/` or, with `--record` (a tree without changes and a HEAD reachable from `origin/main`), to `bench/results/corpus/pulp/<target>/`, so every recorded run names one main commit, with identity, versions, outcome, size, cost and machine fields. The load average is recorded with every result and read when results are compared. Results stay in this repository while all inputs are open; a corpus with commercial PDKs is never published, because PDK and cell names are under NDA.

### Measuring

`cargo xtask bench corpus elaborate [--tool sc|yosys] [--variant ID] [--max-size 5M] [--timeout 1800] [--mem-cap 24]` runs each variant in its own process. `sc` runs `rtl.read` and `synth.elaborate` with the pinned slang worker on the variant's file list and top, with the variant's Slang options as knobs of `synth.elaborate`; an option the harness does not know stops the sweep. `yosys` runs the package's `make elaborate` with Yosys 0.70.

`bench corpus measure` runs the command as a child subreaper, kills the whole process tree at the time limit or the memory cap, and records a signal it did not send as `crash` and a worker failure as `worker_error`. Process tree measurement requires Linux; the corpus elaboration, synthesis and profiling commands report an error on other platforms before starting tools. `max_rss_mib` is the largest resident set of one process of the tree (`getrusage(RUSAGE_CHILDREN)`); `sampled_peak_mib` is the largest sum over the tree in one 100 ms sample, which the cap compares with. `sha256` is the hash of the encoded Word IR.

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

The constraint file is the `asap7/default.sdc` of the variant (the package has no other). Its `set_driving_cell` names `INVx1_ASAP7_75t_R`, which the sky130 library does not have; `io.read_sdc` warns with `SDC0019` (file, line and cell name) and `synth.map` does not use driving cells, so the cell name and `set_load 1.0` (in the ASAP7 library unit) have no effect on the netlist.

The limit of a variant is CPU time: the sum over its steps of the user and system time of every process of the tree (`--cpu-limit`, default 1800 s). The wall time limit is 4 times that, as a backstop. The step that reaches a limit is killed and recorded as `timeout` with the limit that was reached; a step that would start with the budget spent is recorded as `timeout` and not started. The memory cap applies to each step; it defaults to the memory of the host divided by `--jobs`, and the command refuses a `--mem-cap` with `--jobs` times it above the memory of the host. The first failing step ends the variant. A failure of the harness itself (file list, constraint file, process measurement, netlist) is a failed row of its step, not an error of the sweep. Cells, flops and area are those of the written netlist with every module instance counted. The result file is `<UTC time>-sc-synth-sky130.json` under `bench/results/corpus/pulp/sc-synth-sky130/` with `--record`, else under `target/bench/corpus/pulp/sc-synth-sky130/`.

Sweep `20261102T162711Z-sc-synth-sky130`, commit `6ad11db9`, `--max-size 100M --jobs 3 --mem-cap 16`: CPU limit 1800 s and wall limit 7200 s per variant, memory cap 16 GiB per step, 3 variants at a time on a shared 8-core, 16-thread host with 62 GiB, load average 10 to 39. No variant is skipped. CPU seconds are those of the step (`opt` is `synth.logic_opt`, `check` is `synth.check`) and of the whole variant; MiB is the largest resident set of one process of any step. Cells, flops and area count every module instance.

| Variant | Estimate | Result | Cells | Flops | Area (um2) | `opt` CPU s | `map` CPU s | `check` CPU s | CPU s | MiB |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `ara.default` | 1M | ok | 1341299 | 73433 | 8796794 | 192 | 136 | 119 | 610 | 1991 |
| `cheshire.default` | 500k | ok | 849469 | 125046 | 7098492 | 284 | 114 | 97 | 524 | 1978 |
| `cv32e40p.default` | 20k | ok | 37951 | 2623 | 256012 | 7 | 7 | 2 | 18 | 499 |
| `cva6.default` | 200k | ok | 329960 | 37459 | 2605436 | 158 | 109 | 91 | 371 | 1441 |
| `cvfpu.fp32_fma` | 10k | ok | 6212 | 0 | 32616 | 2 | 2 | 2 | 6 | 139 |
| `cvfpu.full` | 200k | ok | 296700 | 8698 | 1759264 | 49 | 48 | 20 | 123 | 617 |
| `ibex.full` | 500k | ok | 263375 | 60915 | 2550076 | 36 | 79 | 54 | 173 | 630 |
| `ibex.minimal` | 20k | ok | 17227 | 2050 | 135604 | 3 | 3 | 1 | 8 | 309 |
| `ita.default` | 500k | ok | 742235 | 33823 | 5510746 | 289 | 159 | 137 | 590 | 866 |
| `mempool.mempool` | 10M | ok | 16075762 | 1355395 | 114988071 | 98 | 88 | 54 | 258 | 1654 |
| `mempool.minpool` | 1M | ok | 1217831 | 124581 | 9176810 | 50 | 34 | 16 | 111 | 803 |
| `mempool.terapool` | 50M | ok | 69765136 | 4928857 | 488430310 | 255 | 326 | 168 | 806 | 4146 |
| `nvdla.top` | 1M | ok | 869582 | 175425 | 8668589 | 154 | 95 | 55 | 325 | 1542 |
| `opope.default` | 500k | ok | 504872 | 56407 | 3874755 | 8 | 8 | 4 | 23 | 294 |
| `pulp_c910.default` | 1M | ok | 1325736 | 106575 | 9570571 | 178 | 148 | 81 | 438 | 2223 |
| `redmule.default` | 5M | ok | 6598626 | 759005 | 63945235 | 759 | 476 | 174 | 1502 | 10151 |
| `serial_link.default` | 10k | ok | 12542 | 2490 | 116682 | 2 | 1 | 0 | 4 | 389 |
| `snitch_cluster.default` | 2M | ok | 3668189 | 319857 | 26499619 | 423 | 255 | 238 | 955 | 2461 |
| `snitch_cluster.default_latch` | 2M | ok | 3610391 | 293073 | 26006565 | 389 | 227 | 220 | 872 | 2333 |
| `snitch_cluster.minimal` | 1M | ok | 1222881 | 226497 | 11084595 | 324 | 368 | 366 | 1087 | 2342 |
| `snitch_cluster.occamy` | 100M | ok | 176073072 | 15353136 | 1271981711 | 404 | 229 | 224 | 898 | 3219 |
| `spatz.default` | 2M | ok | 1917724 | 136282 | 13210252 | 147 | 103 | 70 | 337 | 1585 |
| `spi_host.default` | 20k | ok | 24909 | 5339 | 207479 | 3 | 3 | 1 | 9 | 440 |

23 of 23 variants reach a netlist that `synth.check` proves, within the limits; no variant hits a limit or the memory cap. The largest share of the CPU limit is `redmule.default` (1502 s of 1800 s, 759 s of it in `synth.logic_opt`); the largest step memory is its `synth.map` (10151 MiB).

## What would change it

- A newer package release, a sky130 technology directory or a synthesis target changes the manifest and adds result files.
- A corpus that needs more than the release package (generated RTL, our own variants) needs a nix derivation that builds the package from a pinned clone.
