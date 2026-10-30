---
title: Benchmark corpus
---

## Decision

The RTL benchmark corpus is the PULP benchmark suite (`pulp-platform/eda-benchmarks`), release package `pulp-benchmarks-v0.1.0.tar.gz`: 23 variants of 16 designs, from about 10k to about 100M cells. Each variant brings its file list (`filelist.f`), its Slang options (`yosys-slang.args`), and per technology an SDC (`default.sdc`) and a Yosys script (`yosys.tcl`); the package has ASAP7 only.

- **Pin.** `nix/pulp-bench.nix` fetches the package by URL and hash (`.#pulp-bench`). `SC_PULP_BENCH` points at it in `nix develop .#synth` and `.#ref`; `cargo xtask cache --gcroots --synth` or `--ref` keeps it. The package names its release (`VERSION`) and source commit (`SOURCE_COMMIT`).
- **Manifest.** `bench/corpus/pulp.toml` is generated from the package by `cargo xtask bench corpus manifest`; `--check`, also run before every sweep, fails if it differs. Per variant: id, design, description, cell estimate, clock period, top, technologies, Slang options, black-box memory cells and targets.
- **Targets.** `elaborate` (every variant), `synth` (a Yosys script exists), `full-flow` and `pnr` (an SDC and no memory macro; 9 variants). Only `sc-elaborate` and `yosys-elaborate` run.
- **Results** are tracking only: no expected status, no gate. One JSON file per sweep in `bench/results/corpus/pulp/<target>/<UTC time>-<target>.json`, never rewritten, with identity, versions, outcome, size, cost and machine fields.

### Measuring

`cargo xtask bench corpus elaborate [--tool sc|yosys] [--variant ID] [--max-size 5M] [--timeout 1800] [--mem-cap 24]` runs each variant in its own process. `sc` runs `rtl.read` and `synth.elaborate` with the pinned slang worker on the variant's file list and top, with the variant's Slang options as knobs of `synth.elaborate`; an option the harness does not know stops the sweep. `yosys` runs the package's `make elaborate` with Yosys 0.70.

`bench corpus measure` runs the command as a child subreaper, kills the whole process tree at the time limit or the memory cap, and records a signal it did not send as `crash` and a worker failure as `worker_error`. `max_rss_mib` is the largest resident set of one process of the tree (`getrusage(RUSAGE_CHILDREN)`); `sampled_peak_mib` is the largest sum over the tree in one 100 ms sample, which the cap compares with. `sha256` is the hash of the encoded Word IR.

## Results

Sweep `20261030T112531Z-sc-elaborate`, commit `f2e4edf1`, time limit 1800 s, memory cap 24 GiB, shared 16-core host with 61 GiB, load average 19 to 60. Skipped by size: `mempool.mempool`, `mempool.terapool`, `snitch_cluster.occamy`. Status is `ok` or the first error code; MiB is `max_rss_mib`, Ops are Word IR ops.

| Variant | Estimate | Status | s | MiB | Ops |
| --- | ---: | --- | ---: | ---: | ---: |
| `ara.default` | 1M | `WRD0104` | 23.9 | 679 |  |
| `cheshire.default` | 500k | `WRD0104` | 14.0 | 578 |  |
| `cv32e40p.default` | 20k | ok | 0.5 | 63 | 49939 |
| `cva6.default` | 200k | ok | 18.5 | 487 | 2411575 |
| `cvfpu.fp32_fma` | 10k | ok | 0.3 | 35 | 1072 |
| `cvfpu.full` | 200k | ok | 3.4 | 215 | 72779 |
| `ibex.minimal` | 20k | ok | 0.8 | 59 | 9829 |
| `ibex.full` | 500k | `RTL0202` | 1.1 | 83 |  |
| `ita.default` | 500k | ok | 8.5 | 332 | 1311416 |
| `mempool.minpool` | 1M | `WRD0104` | 3.6 | 155 |  |
| `nvdla.top` | 1M | ok | 4.2 | 413 | 136035 |
| `opope.default` | 500k | `WRD0104` | 0.4 | 85 |  |
| `pulp_c910.default` | 1M | `WRD0104` | 10.8 | 720 |  |
| `redmule.default` | 5M | `WRD0104` | 7.9 | 428 |  |
| `serial_link.default` | 10k | ok | 0.7 | 37 | 61875 |
| `snitch_cluster.minimal` | 1M | `WRD0104` | 18.2 | 492 |  |
| `snitch_cluster.default` | 2M | `WRD0104` | 18.9 | 510 |  |
| `snitch_cluster.default_latch` | 2M | `WRD0104` | 16.0 | 513 |  |
| `spatz.default` | 2M | `RTL0213` | 7.1 | 332 |  |
| `spi_host.default` | 20k | ok | 1.2 | 72 | 215808 |

9 of 20 elaborate. No `worker_error`, `timeout`, `memory_cap` or `crash`.

First errors:

- `WRD0104`, a combinational cycle, in `ara_sequencer` (`ara.default`), `axi_xbar` (`cheshire.default`), `axi_dw_upsizer` (`mempool.minpool`), `opope_top` (`opope.default`), `c910_axi_wrap` (`pulp_c910.default`), `redmule_top` (`redmule.default`) and `axi_mcast_xbar` (`snitch_cluster.minimal`, `snitch_cluster.default`, `snitch_cluster.default_latch`).
- `RTL0213`, `**` with a computed signed exponent: `spatz.default`.
- `RTL0202`, two continuous assigns to one variable (`icache_data_alert`, from a generate loop) [@ieee1800-2023, clause 6.5]: `ibex.full`.

## What would change it

- A newer package release, a sky130 technology directory or a synthesis target changes the manifest and adds result files.
- A corpus that needs more than the release package (generated RTL, our own variants) needs a nix derivation that builds the package from a pinned clone.
