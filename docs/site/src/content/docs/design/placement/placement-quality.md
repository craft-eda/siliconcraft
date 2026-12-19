---
title: Placement quality
---

## Decision

The placement flow (`io.read_bookshelf`, `place.global`, `place.legalize`, `place.detailed`, `place.check`, `io.write_bookshelf`; `bench/flows/ispd2005.toml`) is held to a gate on the eight ISPD 2005 benchmarks. `cargo xtask bench ispd2005 --place` (inside `nix develop .#bench`) runs it and exits non-zero on a miss:

- every placement is legal by the contest script `legal2.pl` (0 errors of every type), every written node is `N`, and our HPWL equals the one of `hpwl.pl` to its printed precision;
- the geometric mean of the ratios of the HPWL after detailed placement (`hpwl.pl`) to the reference is at most 1.05, and each ratio is at most 1.10, bigblue4 included.

The reference is Table 2 of [@dp19, p. 6], the DREAMPlace column after detailed placement, pinned in `bench/reference/ispd2005.toml`. The gate is `ispd::gate`; the limits are the constants `GEOMEAN_MAX` and `EACH_MAX` and are checked on hand ratios by `gate_math_geomean_and_max`.

The flow gives two knobs the contest setting in place of their default for real designs: `place.global.target_density` 1.0, since the contest has no density constraint [@eplace15, section 7.1, p. A:25], and `place.dp.max_displacement_x` and `_y` 0 (no bound), since the detailed placer of the reference bounds none. With the defaults (0.60 or what the cells need, and 5 and 1 row heights) adaptec1 gives 1.1887. The tests `the_flow_places_at_the_contest_density` and `the_flow_bounds_no_displacement` check that the flow sets them.

The flow also holds a determinism gate: `cargo xtask bench ispd2005 --place-determinism adaptec1` runs it at 1 and 16 threads and resumed from each step that stores a checkpoint, and requires equal checkpoint hashes at every step and the same written `.pl`.

The defaults of `place.dp` keep detailed placement fast. `cargo xtask bench ispd2005 --place-sweep` on adaptec1 to adaptec4 measured the alternatives (one knob at a time, then combinations; tables under [Evidence](#evidence)). The least mean HPWL is `rounds` 20, `min_gain` 0.0001, `candidates` 64, `ism_window` 16, about 0.3 percent under the defaults, for a `detailed` step two to ten times as long. Run time is preferred, so `rounds` 10, `min_gain` 0.001, `candidates` 16 and `ism_window` 8 stay and are `proposed`; the faster setting is the measured alternative. `net_degree_max` and `ism_size` are measured-insensitive: their HPWL lies inside a 0.03 percent band and the time differences at the load of the sweep are noise, so they keep their values. The switches `swap`, `reorder` and `ism` stay on: each pays. The pass order is the one of ABCDPlace (see `detailed-placement`).

Runtime and peak memory are recorded for each benchmark on [ISPD 2005 placement](/benchmarks/ispd2005-placement/#cost). No runtime or memory budget is set.

## Evidence

**Gate.** The table of all eight benchmarks (HPWL after legalisation and detailed placement, the reference, the ratios and the `legal2.pl` errors) is on [ISPD 2005 placement](/benchmarks/ispd2005-placement/#gate). Release build of main at `4ccaaf5c` plus the commit that adds the gate, with the `place.dp` defaults in the code, 16 threads, `nix develop .#bench`, ISPD 2005 files from the nix store, DP19 Table 2 as the reference. The host is shared; the load average (1, 5 and 15 minutes) at the end of each benchmark is in [the cost table](/benchmarks/ispd2005-placement/#cost). Log: `.scratch/experiments/place-quality/gate-final-defaults.log`.


The geometric mean is 1.0297 (limit 1.05) and the greatest ratio 1.0863, bigblue3 (limit 1.10): the gate holds. On the results page, GP, LG and DP are the HPWL (`place.hpwl.dbu`) of the committed positions after `place.global`, `place.legalize` and `place.detailed`, over the same reference (DP19 Table 2 has no value for the earlier stages, so the GP and LG ratios say where the length stands, not how far from a target).

Where each stage stands. Legalisation adds 2.2 to 6.9 percent to the length of global placement (Abacus moves each cell to the nearest site of its row with the cells already there [@abacus08]); detailed placement takes 0.5 to 5.1 percent of it back.

The per-benchmark shares, the iterations of global placement and the passes of detailed placement are on [ISPD 2005 placement](/benchmarks/ispd2005-placement/#gate).

bigblue3 is the one far from the others: its global placement is already 11.2 percent over the reference (the only benchmark with movable macros, 2485; ePlaceMS15 mLG and cGP, see `global-placement`).
**Cost.** The same run. Seconds are wall time of the step (`siliconcraft run` of one step, so including the checkpoint read and write); memory is the highest `VmHWM` polled every 50 ms over the six steps (the last 50 ms can be missed). Both are measurements on a loaded host, not results, and vary from run to run (the load average is given with each benchmark on the results page).

The per-benchmark times, peak memory and load average are on [ISPD 2005 placement](/benchmarks/ispd2005-placement/#cost). The six steps take 33 s (bigblue1) to 565 s (bigblue3) of wall time and 1.16 GiB (bigblue1) to 7.82 GiB (bigblue4) of peak resident memory.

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

`min_gain` is the lever: with 0.001 the run stops after about 4 passes, and 0 and 0.0001 run on to the `rounds` limit of 10 and gain 0.2 percent more. Each pass kind pays: switching off swap, re-ordering or matching costs 0.63, 0.42 and 0.15 percent. `net_degree_max` and `ism_size` make no difference above 0.03 percent. The combinations, with `rounds` raised so that the limit does not decide, are in the second table.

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

- `place.global.hpwl_ref_um` stays 3.5e5, the ePlace15 value [@eplace15, p. A:22] with the ISPD 2005 unit read as one micron. `io.read_bookshelf` loads one DBU per micron, so the reference is 3.5e5 DBU here and the gate run with the knob in microns gives the gate table to the last digit (release build of `76a0ff1e` plus the commit that takes the reference in microns, 16 threads, `nix develop .#bench`; geometric mean 1.0297, bigblue3 1.0863; the determinism gate holds with equal hashes at every step; logs `ispd-gate.log` and `determinism.log` in `.scratch/experiments/place-convergence/`). On sky130 it is 3.5e8 DBU; the measurement on the pinned designs is on `global-placement`.
- There is no `place.global.grain` knob. The chunk of the weighted-average wirelength is a parameter of `gp::wa` that changes no bit of the result (`wa_bits_1_8_16` tests four grains), and the reductions use the fixed `sc-kernel` `GRAIN` on purpose (`sc-kernel` `chunks.rs`: no tunable grain). The solver passes `GRAIN`; a value would be a run-time setting with no effect on the result, and none was measured.

**sky130.** `crates/sc-app/tests/it/place_sky130.rs` (`sky130_end_to_end_is_legal`, needs `SC_SKY130_HD`) runs `floorplan.init`, `place.global`, `place.legalize`, `place.detailed` and `place.check` with `require: legal` on the 20-cell sky130 netlist of `sc-io` test data (4 rows, 10 pins). It checks from the database tables, not with `sc-place`: rows alternate `N` and `FS`, every instance sits on a row in the orientation of the row, on whole sites, inside the row and without overlap, some cell is off its row origin, and the HPWL of `place.check` equals the one computed in the test from the centres of the LEF pin shapes (a pin of an `FS` cell mirrored in y) and the I/O pin shapes, to the unit. Detailed placement is never longer than the legalised placement and the check step reports the same length.

## Routability score

**Decision.** A placement is also scored by how well it routes, in the units of the router: `cargo xtask bench place-eval --route 1|2|3` ([method](/benchmarks/place-eval-method/#routability-levels)). Level 1 reads congestion maps, level 2 adds one iteration 0 of `route.detailed` and level 3 the repair. Each level contains the one before.

- Global-route overflow alone is not the judge: it correlates poorly with the violations of the detailed router [@ispd15bench, p. 1 to 3]. On the placement of `ibex.full` that does not route, `route.global` reports no overflow worth the name (peak use 0.97 of capacity) while iteration 0 of the detailed router has 328,000 to 365,000 violations. So the score reads the violations themselves from level 2 on, and level 3 (the real residual after the repair) is the judge when levels 2 and 3 disagree.
- The unit is the use of the window around a GCell (demand over free track length of the 17 x 17 GCells, 117 um at 6.9 um): the router clears everything below 0.6 and keeps a share that grows with the use above it. The bands (below 0.6, 0.6 to 0.7, 0.7 to 0.8, 0.8 to 0.85, above 0.85) are those of the study that found it, and the share the repair keeps per band (`bench/reference/route-kept-share.toml`) turns the iteration 0 violations of a placement into a predicted residual without the repair.
- Cell density and pin density are not enough: the part of `ibex.full` that does not route lies inside the clean envelope on both (`bench/reference/route-envelope.toml`, the largest value over the windows of the two designs that route to zero violations) and outside it on wire per pin and use. So the score carries wire per pin (RUDY wire per um squared over signal pins per um squared) and the share of windows above each clean maximum.
- ACE is the average congestion of the top 0.5, 1, 2 and 5 percent of the GCells [@glare12], computed by `sc_grid::rank` for each provider (`place.rudy`, `route.estimate`, `route.global`), so a provider is judged by what it says of the worst GCells.
- The anatomy tells what the violations are: the share that touches a signal pin shape on the layer of the violation or the routing layer below it through one cut (a via rule: on the routing layers it joins), the share with a supply net or floating power or ground pins among its owners, and per master the violations observed over the number the place predicts (the density of the located violations of the 3 x 3 GCells around each instance times its area; both counts are of the violations with a master under them, so the ratios average 1 by area). The pin-shape distance of the notes is 0.2 um; whether it follows the kit's spacing is open.
- The score is a function of files `siliconcraft` writes (the maps of `place.rudy`, `place.congestion`, `route.estimate` and `route.global`, the `violations_out` and `anatomy_out` of `route.detailed`), so the same inputs give the same numbers at any thread count of `siliconcraft`. The serial parts of the scorer cost O(GCells) and O(violations), a few seconds against the minutes of the `siliconcraft` runs.

**Evidence.** The score reproduces the tables of the route fundamental study on its own files (the global route map and the iteration 0 violations of that study, with the `place.rudy` map of the same placement): the GCells per band of the 117 um window use are 62,289, 21,257, 11,832, 7,317 and 9,195 (the study: the same, its two lowest rows together), the iteration 0 violations are 365,050 with the study's counts per rule and layer (210,308 met1 shorts, 79,101 met2 shorts, 33,936 met1 spacing), and the violations per GCell of the upper four bands are 2.22, 5.55, 10.22 and 13.16 (the study 2.22, 5.55, 10.23, 13.16; it bins a marker by its centre, the score by its lower-left corner, as the reference checker counts it). `the_study_tables_are_reproduced` in `xtask-stack/src/place_eval/route/tests.rs` is that check (ignored; it needs the files). On the hot region of the study (35,983 GCells) and the rest, the window counts equal the study's (30,560 and 67,096 windows of 117 um, 33,976 and 72,626 of 3 x 3 GCells). RUDY and wire per pin of the windows are within 1 to 2 percent of the study's, because `siliconcraft` puts a pin at the centre of all its shapes and the study at the centre of its first rectangle.

**New base.** The placement of `ibex.full` of the main flow (the checkpoint after CTS, 298 x 298 GCells of 6.9 um, no region): iteration 0 has 322,569 violations, 151,508 after five iterations of the repair. The kept share per band of the 117 um window use of `route.global` is 4.6 % below 0.6, 21.8 % from 0.6 to 0.7, 64.7 % from 0.7 to 0.8 and above 1 in the two upper bands (the repair adds violations there), which replaces the rows of the study. Binned by the window use of each provider, the iteration 0 violations have a Spearman rank correlation with the use of 0.45 for `route.global`, 0.43 for `route.estimate` and 0.40 for `place.rudy`; the use of `place.rudy` puts 295,526 of the violations in the lowest band, so its bands do not separate the hot windows.

## Revisit when

- A change to the router or the global router changes the iteration 0 violations of a placement or its bands (a fresh run of the current router on the placement of the study has 328,496 iteration 0 violations against the study's 365,050): refresh the kept-share rows with level 3 and review them.
- The clean envelope is built from other designs than the two it came from.
- The distance that makes a violation "near a pin" is tied to the spacing of the kit.

- A pinned sky130 design (`ibex-small`, `cdc-fifo-gray`) is placed by this flow: run the `place.dp` sweep on it; the choice between speed and the 0.3 percent is the owner's.
- A runtime or memory budget is set: the sweep above shows what each knob costs; `min_gain` and `candidates` carry most of the `detailed` time.
- A change to global placement, legalisation or detailed placement moves the geometric mean towards 1.05, or a ratio towards 1.10: the gate table says in which stage a benchmark loses.
- Another reference table replaces DP19 Table 2: change `bench/reference/ispd2005.toml` and the limits together.
