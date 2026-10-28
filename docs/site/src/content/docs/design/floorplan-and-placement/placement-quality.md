---
title: Placement quality
---

## Decision

The placement flow (`io.read_bookshelf`, `place.global`, `place.legalize`, `place.detailed`, `place.check`, `io.write_bookshelf`; `bench/flows/ispd2005.toml`) is held to a gate on the eight ISPD 2005 benchmarks. `cargo xtask bench ispd2005 --place` (inside `nix develop .#bench`) runs it and exits non-zero on a miss:

- every placement is legal by the contest script `legal2.pl` (0 errors of every type), every written node is `N`, and our HPWL equals the one of `hpwl.pl` to its printed precision;
- the geometric mean of the ratios of the HPWL after detailed placement (`hpwl.pl`) to the reference is at most 1.05, and each ratio is at most 1.10, bigblue4 included.

The reference is Table 2 of [@dp19, p. 6], the DREAMPlace column after detailed placement, pinned in `bench/reference/ispd2005.toml`. The gate is `ispd::gate`; the limits are the constants `GEOMEAN_MAX` and `EACH_MAX` and are checked on hand ratios by `gate_math_geomean_and_max`.

The flow also holds a determinism gate: `cargo xtask bench ispd2005 --place-determinism adaptec1` runs it at 1 and 16 threads and resumed from each step that stores a checkpoint, and requires equal checkpoint hashes at every step and the same written `.pl`.

The defaults of `place.dp` keep detailed placement fast. `cargo xtask bench ispd2005 --place-sweep` on adaptec1 to adaptec4 measured the alternatives (one knob at a time, then combinations; below). The least mean HPWL is `rounds` 20, `min_gain` 0.0001, `candidates` 64, `ism_window` 16, about 0.3 percent under the defaults, for a `detailed` step two to ten times as long. Run time is preferred, so `rounds` 10, `min_gain` 0.001, `candidates` 16 and `ism_window` 8 stay and are `proposed`; the faster setting is the measured alternative. `net_degree_max` and `ism_size` are measured-insensitive: their HPWL lies inside a 0.03 percent band and the time differences at the load of the sweep are noise, so they keep their values. The switches `swap`, `reorder` and `ism` stay on: each pays. The pass order is the one of ABCDPlace (see `detailed-placement`).

Runtime and peak memory are recorded for each benchmark below. No runtime or memory budget is set.

## Evidence

**Gate.** Release build of main at `4ccaaf5c` plus the commit that adds the gate, with the `place.dp` defaults in the code, 16 threads, `nix develop .#bench`, ISPD 2005 files from the nix store, DP19 Table 2 as the reference. The host is shared; the load average (1, 5 and 15 minutes) at the end of each benchmark is in the second table. Log: `.scratch/experiments/place-quality/gate-final-defaults.log`.

| Benchmark | HPWL after LG | HPWL after DP (`hpwl.pl` = ours) | Reference | GP / ref | LG / ref | DP / ref | `legal2.pl` errors |
| --- | --- | --- | --- | --- | --- | --- | --- |
| adaptec1 | 75518339 | 74710059 | 73.30e6 | 0.9865 | 1.0303 | 1.0192 | 0 |
| adaptec2 | 82575198 | 81817714 | 82.19e6 | 0.9702 | 1.0047 | 0.9955 | 0 |
| adaptec3 | 199340881 | 196902121 | 194.12e6 | 0.9858 | 1.0269 | 1.0143 | 0 |
| adaptec4 | 186640659 | 182935361 | 174.43e6 | 1.0134 | 1.0700 | 1.0488 | 0 |
| bigblue1 | 90246658 | 89809347 | 89.43e6 | 0.9871 | 1.0091 | 1.0042 | 0 |
| bigblue2 | 143255695 | 140334791 | 136.69e6 | 0.9808 | 1.0480 | 1.0267 | 0 |
| bigblue3 | 348088703 | 330221058 | 303.99e6 | 1.1118 | 1.1451 | 1.0863 | 0 |
| bigblue4 | 790849330 | 777305263 | 743.75e6 | 1.0193 | 1.0633 | 1.0451 | 0 |

The geometric mean is 1.0297 (limit 1.05) and the greatest ratio 1.0863, bigblue3 (limit 1.10): the gate holds. GP, LG and DP are the HPWL (`place.hpwl.dbu`) of the committed positions after `place.global`, `place.legalize` and `place.detailed`, over the same reference (the table has no value for the earlier stages, so the first two ratios say where the length stands, not how far from a target).

Where each stage stands. Legalisation adds 2.2 to 6.9 percent to the length of global placement (Abacus moves each cell to the nearest site of its row with the cells already there [@abacus08]); detailed placement takes 0.5 to 5.1 percent of it back:

| Benchmark | LG over GP | DP under LG | GP iterations | DP passes |
| --- | --- | --- | --- | --- |
| adaptec1 | +4.4 percent | -1.1 percent | 364 | 4 |
| adaptec2 | +3.6 percent | -0.9 percent | 381 | 4 |
| adaptec3 | +4.2 percent | -1.2 percent | 404 | 4 |
| adaptec4 | +5.6 percent | -2.0 percent | 398 | 6 |
| bigblue1 | +2.2 percent | -0.5 percent | 417 | 3 |
| bigblue2 | +6.9 percent | -2.0 percent | 372 | 6 |
| bigblue3 | +3.0 percent | -5.1 percent | 532 (468 mGP, 64 cGP) | 10 |
| bigblue4 | +4.3 percent | -1.7 percent | 448 | 6 |

bigblue3 is the one far from the others: its global placement is already 11.2 percent over the reference (the only benchmark with movable macros, 2485; ePlaceMS15 mLG and cGP, see `global-placement`).
**Cost.** The same run. Seconds are wall time of the step (`sc flow run` of one step, so including the checkpoint read and write); memory is the highest `VmHWM` polled every 50 ms over the six steps (the last 50 ms can be missed). Both are measurements on a loaded host, not results, and vary from run to run (the load average is the first column of three).

| Benchmark | `global` | `detailed` | All six steps | Peak resident | Load average at the end |
| --- | --- | --- | --- | --- | --- |
| adaptec1 | 319.0 s | 9.2 s | 375 s | 1.73 GiB | 68.04 75.45 66.25 |
| adaptec2 | 71.5 s | 22.3 s | 110 s | 1.57 GiB | 43.59 65.64 64.47 |
| adaptec3 | 252.6 s | 38.9 s | 318 s | 2.45 GiB | 71.13 68.65 65.57 |
| adaptec4 | 48.2 s | 12.8 s | 76 s | 2.34 GiB | 22.78 52.07 59.92 |
| bigblue1 | 21.2 s | 4.8 s | 33 s | 1.16 GiB | 11.96 43.59 56.50 |
| bigblue2 | 40.3 s | 16.3 s | 66 s | 1.55 GiB | 13.34 36.96 53.18 |
| bigblue3 | 468.6 s | 59.0 s | 565 s | 5.50 GiB | 24.92 51.39 55.65 |
| bigblue4 | 365.8 s | 113.8 s | 561 s | 7.82 GiB | 28.68 41.68 48.55 |

The load ran from 12 to 75, so the times differ by several times from run to run (adaptec1 `global` took 18 s at load 14 in another run of the same code).

**Held-out designs.** adaptec1 to adaptec4 are the tuning designs of the sweep. bigblue1 to bigblue4 were not used for tuning. The slower, lower-HPWL setting (`rounds` 20, `min_gain` 0.0001, `candidates` 64, `ism_window` 16) also improves DP/ref there: 1.0042 to 1.0034, 1.0267 to 1.0235, 1.0863 to 1.0794 and 1.0451 to 1.0418, with a geometric mean of 1.0262 over all eight; the gate holds with either setting. Its `detailed` step took 13.4 s, 135.7 s, 123.3 s and 276.2 s on bigblue1 to bigblue4 (load 15 to 64).

**Determinism.** `--place-determinism adaptec1` (release build, `run.threads` 1 and 16; load average 44.01, 45.66, 48.99 at the start and 152.23, 104.21, 76.52 at the end, with the default `place.dp` knobs). The flow at 1 thread and at 16 threads, and the flow resumed at 16 threads from `global`, `legalize` and `detailed` of the 1-thread run, give the same SHA-256 of the checkpoint file at every step (`read`, `global`, `legalize`, `detailed`), the same alias of the two query steps (`check`, `write`), and the same bytes of `out/design.pl`. A run resumed at a query step is not made: it would store a full checkpoint where the others store an alias, so the files would differ in kind and not in content. Log: `.scratch/experiments/place-quality/determinism.log`.

**Detailed placement defaults.** `--place-sweep adaptec1 adaptec2 adaptec3 adaptec4`: the flow up to `place.legalize` once per design, then `place.detailed` once per setting on the same legal placement. Inputs: the four ISPD 2005 designs, release build, 16 threads, base `4ccaaf5c`. HPWL is relative to the base setting of the same design, `default`: `rounds` 10, `min_gain` 0.001, `candidates` 16, `ism_window` 8 (the defaults), the rest as now (74710059, 81817714, 196902121 and 182935361 DBU after detailed placement); the tables give the mean over the four. Times are the mean wall time of the `detailed` step, on a host whose load average ran between 16 and 68, so they order the settings roughly and are not results. Logs: `sweep-one-knob.log` and `sweep-combined.log` in `.scratch/experiments/place-quality/`.

| Setting (one knob changed) | Mean relative HPWL | Mean passes | Mean time |
| --- | --- | --- | --- |
| `min_gain` 0 | 0.99805 | 10.0 | 18.7 s |
| `min_gain` 0.0001 | 0.99805 | 10.0 | 17.4 s |
| `min_gain` 0.0005 | 0.99892 | 6.5 | 12.2 s |
| `ism_window` 32 | 0.99928 | 5.0 | 15.3 s |
| `ism_window` 16 | 0.99943 | 5.0 | 11.3 s |
| `candidates` 64 | 0.99946 | 4.8 | 10.3 s |
| `candidates` 32 | 0.99956 | 4.8 | 11.1 s |
| `net_degree_max` 100 and 300 | 0.99998 | 4.5 | 9.4 s |
| default | 1.00000 | 4.5 | 11.0 s |
| `rounds` 20 | 1.00000 | 4.5 | 9.4 s |
| `ism_size` 200 and 400 | 1.00001 | 4.5 | 9.4 s |
| `net_degree_max` 3000 | 1.00011 | 4.5 | 11.4 s |
| `rounds` 5 | 1.00021 | 4.2 | 9.9 s |
| `ism_size` 25 | 1.00026 | 4.2 | 8.6 s |
| `ism_size` 50 | 1.00029 | 4.2 | 9.1 s |
| `candidates` 8 | 1.00034 | 4.5 | 13.5 s |
| `ism_window` 4 | 1.00045 | 4.2 | 8.6 s |
| `candidates` 4 | 1.00072 | 4.5 | 11.7 s |
| `min_gain` 0.002 | 1.00114 | 3.2 | 7.0 s |
| matching off | 1.00149 | 4.2 | 7.1 s |
| `rounds` 3 | 1.00151 | 3.0 | 9.1 s |
| `min_gain` 0.005 | 1.00307 | 2.0 | 6.5 s |
| local re-ordering off | 1.00416 | 4.0 | 5.6 s |
| `rounds` 1 | 1.00592 | 1.0 | 4.3 s |
| swap off | 1.00633 | 3.5 | 7.9 s |

`min_gain` is the lever: with 0.001 the run stops after about 4 passes, and 0 and 0.0001 run on to the `rounds` limit of 10 and gain 0.2 percent more. Each pass kind pays: switching off swap, re-ordering or matching costs 0.63, 0.42 and 0.15 percent. `net_degree_max` and `ism_size` make no difference above 0.03 percent. The combinations, with `rounds` raised so that the limit does not decide:

| Setting | Mean relative HPWL | Mean passes | Mean time |
| --- | --- | --- | --- |
| `rounds` 20, `min_gain` 0.0001, `candidates` 64, `ism_window` 16 | 0.99671 | 14.8 | 30.4 s |
| `rounds` 40, `min_gain` 0 | 0.99681 | 40.0 | 63.0 s |
| `rounds` 20, `min_gain` 0.0001, `candidates` 64 | 0.99702 | 14.8 | 38.3 s |
| `rounds` 20, `min_gain` 0.0001, `ism_window` 16 | 0.99713 | 14.8 | 31.3 s |
| `rounds` 20, `min_gain` 0.0001 | 0.99743 | 14.2 | 21.5 s |
| `min_gain` 0.0001 (`rounds` 10) | 0.99805 | 10.0 | 16.0 s |

The least HPWL is `rounds` 20, `min_gain` 0.0001, `candidates` 64, `ism_window` 16 (0.33 percent under the base setting; per design 0.99624, 0.99836, 0.99661 and 0.99560), within 0.01 percent of 40 passes without a stop at half the time. It is the measured alternative and not the default (owner decision above). The cost is a `detailed` step two to ten times as long at different loads (bigblue4 70 s to 276 s, about 4 times; bigblue2 13 s to 136 s, about 10 times, at load 63). If quality is preferred over time later, set these four knobs; `min_gain` 0.0005 alone gives 0.1 percent for 1.1 times the time of the base setting.

**Not set.**

- `place.global.hpwl_ref_um` stays 3.5e5, the ePlace15 value [@eplace15, p. A:22] with the ISPD 2005 unit read as one micron. `io.read_bookshelf` loads one DBU per micron, so the reference is 3.5e5 DBU here and the gate run with the knob in microns gives the table above to the last digit (release build of `76a0ff1e` plus the commit that takes the reference in microns, 16 threads, `nix develop .#bench`; geometric mean 1.0297, bigblue3 1.0863; the determinism gate holds with equal hashes at every step; logs `ispd-gate.log` and `determinism.log` in `.scratch/experiments/place-convergence/`). On sky130 it is 3.5e8 DBU; the measurement on the pinned designs is on `global-placement`.
- There is no `place.global.grain` knob. The chunk of the weighted-average wirelength is a parameter of `gp::wa` that changes no bit of the result (`wa_bits_1_8_16` tests four grains), and the reductions use the fixed `sc-kernel` `GRAIN` on purpose (`sc-kernel` `chunks.rs`: no tunable grain). The solver passes `GRAIN`; a value would be a run-time setting with no effect on the result, and none was measured.

**sky130.** `crates/sc-app/tests/place_sky130.rs` (`sky130_end_to_end_is_legal`, needs `SC_SKY130_HD`) runs `floorplan.init`, `place.global`, `place.legalize`, `place.detailed` and `place.check` with `require: legal` on the 20-cell sky130 netlist of `sc-io` test data (4 rows, 10 pins). It checks from the database tables, not with `sc-place`: rows alternate `N` and `FS`, every instance sits on a row in the orientation of the row, on whole sites, inside the row and without overlap, some cell is off its row origin, and the HPWL of `place.check` equals the one computed in the test from the centres of the LEF pin shapes (a pin of an `FS` cell mirrored in y) and the I/O pin shapes, to the unit. Detailed placement is never longer than the legalised placement and the check step reports the same length.

## Revisit when

- A pinned sky130 design (`ibex-small`, `cdc-fifo-gray`) is placed by this flow: run the `place.dp` sweep on it; the choice between speed and the 0.3 percent is the owner's.
- A runtime or memory budget is set: the sweep above shows what each knob costs; `min_gain` and `candidates` carry most of the `detailed` time.
- A change to global placement, legalisation or detailed placement moves the geometric mean towards 1.05, or a ratio towards 1.10: the table says in which stage a benchmark loses.
- Another reference table replaces DP19 Table 2: change `bench/reference/ispd2005.toml` and the limits together.
