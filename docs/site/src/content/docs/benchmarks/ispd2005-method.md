---
title: ISPD 2005 placement, method
description: The ISPD 2005 placement suite, its inputs, the commands that run it and the gate the placement flow must pass.
sidebar:
  order: 22
---

## Inputs

The suite is the eight benchmarks of the ISPD 2005 placement contest [@ispd05]: adaptec1 to adaptec4 and bigblue1 to bigblue4, in the Bookshelf format (`.aux`, `.nodes`, `.nets`, `.wts`, `.pl`, `.scl`).

- **Pin.** `nix/ispd2005.nix` fetches the archives from the contest page by URL and hash (`.#ispd2005`); `SC_ISPD2005` points at the decompressed files in `nix develop .#bench`. The contest page states no licence and publishes no checksums, so the hashes were taken from the downloaded archives. The benchmarks are never copied into the repository.
- **Contest scripts.** `hpwl.pl` (half-perimeter wirelength) and `legal2.pl` (legality check) come from `nix/ispd2005-scripts.nix` (`SC_ISPD2005_SCRIPTS`). Only `cargo xtask` runs them, as `perl` processes in `nix develop .#bench`; they are never shipped.
- **Reference.** `bench/reference/ispd2005.toml` holds the HPWL after detailed placement of the DREAMPlace column of Table 2 of [@dp19, p. 6], transcribed per benchmark with the scale `hpwl.pl` prints.
- **Flow.** `bench/flows/ispd2005.toml`: `io.read_bookshelf`, `place.global` (`init = center`), `place.legalize` (`scope = all`), `place.detailed`, `place.check` (`require: legal`), `io.write_bookshelf`. The runner links the benchmark files as `in/design.*` in a fresh folder, runs one `siliconcraft run` per step (`--from S --to S`, resuming from the run of the step before) with the release `siliconcraft` binary, and so times each step and reads its peak memory.

## Commands

All inside `nix develop .#bench`, release build. The runs on the results pages used 16 threads, the core count of the host; only `--place-determinism` sets the thread count (1 and 16). The harness is `xtask-stack/src/place/ispd.rs`.

| Command | What it does |
| --- | --- |
| `cargo xtask bench ispd2005 --place [names]` | Runs the flow, then `hpwl.pl` and `legal2.pl` on the written `out/design.pl`; checks that every written node is `N` and that our HPWL equals the one of `hpwl.pl` to its printed precision; prints the ratio to the reference per stage; applies the gate. |
| `cargo xtask bench ispd2005 --place-determinism <name>` | Runs the flow at 1 and 16 threads and resumed from each step that stores a checkpoint; requires equal checkpoint hashes at every step and the same written `.pl`. |
| `cargo xtask bench ispd2005 --place-sweep [names]` | Runs the flow up to legalisation once per design and `place.detailed` once per `place.dp` setting on the same legal placement. |
| `cargo xtask bench ispd2005 --load [--only name]` | Reads, groups, builds the synthetic library and loads the design; times it and reads the peak memory. |
| `cargo xtask bench ispd2005 --contest-check <name>` | Compares our HPWL with `hpwl.pl` on the original and a derived `.pl`. |
| `cargo xtask ispd2005-stats` | Reads each design with `sc_bookshelf::read`, groups the nodes and prints the masters table and the smallest scale at which every library length is a whole number of database units. |
| `cargo nextest run -p sc-place --release --run-ignored only ispd2005_filler_counts` | Asserts that none of the eight benchmarks is refused for its filler count. |

Wall times and memory are printed measurements on a shared host, never results; the load average is given with each table.

## Gate

`cargo xtask bench ispd2005 --place` exits non-zero on a miss:

- every placement is legal by `legal2.pl` (0 errors of every type), and every written node is `N`;
- our HPWL equals the one of `hpwl.pl` to its printed precision;
- every benchmark has a reference value (a missing reference fails the gate);
- the geometric mean of the ratios of the HPWL after detailed placement (`hpwl.pl`) to the reference is at most 1.05, and each ratio is at most 1.10, bigblue4 included.

The limits are the constants `GEOMEAN_MAX` and `EACH_MAX` of `ispd::gate`, checked on hand ratios by `gate_math_geomean_and_max`. The determinism gate (`--place-determinism adaptec1`) is a second gate. Changing the reference table means changing `bench/reference/ispd2005.toml` and the limits together. The decision behind the gate is on [Placement quality](/design/placement/placement-quality/).

## Results

- [ISPD 2005 placement](/benchmarks/ispd2005-placement/): wirelength, legality, iterations, run time and memory.
- [ISPD 2005 Bookshelf load](/benchmarks/ispd2005-bookshelf/): masters, load time and peak memory.

No result file is recorded for this suite: those pages read `docs/site/data/ispd2005-placement.toml` and `ispd2005-bookshelf.toml`, which name the command and the build of the run, and the DREAMPlace column of `bench/reference/ispd2005.toml`. The determinism run and the `place.dp` sweep are on [Placement quality](/design/placement/placement-quality/); the order of the passes on [Detailed placement](/design/placement/detailed-placement/); the iterations and movable macros on [Global placement](/design/placement/global-placement/); the library build on [Bookshelf masters](/design/formats-and-io/bookshelf-masters/).
