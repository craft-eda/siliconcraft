---
title: ISPD 2005 placement results
description: Wirelength, legality, iterations, run time and memory of the placement flow on the ISPD 2005 benchmarks.
sidebar:
  order: 6
---

The [method page](/benchmarks/ispd2005-method/) gives the inputs, the commands and the gate. Every table below was written by hand from the log of the command named with it; no result file is recorded for this suite. The build is the commit a section names; a section that names none gave none where it was first written. A design page that set a default from a table keeps the decision and the key numbers and links here for the full table.

## Gate

Command: `cargo xtask bench ispd2005 --place` (all eight benchmarks). Release build of main at `4ccaaf5c` plus the commit that adds the gate, with the `place.dp` defaults in the code, 16 threads, `nix develop .#bench`, ISPD 2005 files from the nix store, DP19 Table 2 as the reference. The host is shared; the load average (1, 5 and 15 minutes) at the end of each benchmark is in the cost table below. Log: `.scratch/experiments/place-quality/gate-final-defaults.log`.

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

bigblue3 is the one far from the others: its global placement is already 11.2 percent over the reference (the only benchmark with movable macros, 2485; ePlaceMS15 mLG and cGP, see [Global placement](/design/placement/global-placement/)).

## Cost

The same run (`--place`). Seconds are wall time of the step (`sc run` of one step, so including the checkpoint read and write); memory is the highest `VmHWM` polled every 50 ms over the six steps (the last 50 ms can be missed). Both are measurements on a loaded host, not results, and vary from run to run (the load average is the first column of three).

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

## Held-out designs

adaptec1 to adaptec4 are the tuning designs of the sweep. bigblue1 to bigblue4 were not used for tuning. The slower, lower-HPWL setting (`rounds` 20, `min_gain` 0.0001, `candidates` 64, `ism_window` 16) also improves DP/ref there: 1.0042 to 1.0034, 1.0267 to 1.0235, 1.0863 to 1.0794 and 1.0451 to 1.0418, with a geometric mean of 1.0262 over all eight; the gate holds with either setting. Its `detailed` step took 13.4 s, 135.7 s, 123.3 s and 276.2 s on bigblue1 to bigblue4 (load 15 to 64).

## Determinism

`--place-determinism adaptec1` (release build, `run.threads` 1 and 16; load average 44.01, 45.66, 48.99 at the start and 152.23, 104.21, 76.52 at the end, with the default `place.dp` knobs). The flow at 1 thread and at 16 threads, and the flow resumed at 16 threads from `global`, `legalize` and `detailed` of the 1-thread run, give the same SHA-256 of the checkpoint file at every step (`read`, `global`, `legalize`, `detailed`), the same alias of the two query steps (`check`, `write`), and the same bytes of `out/design.pl`. A run resumed at a query step is not made: it would store a full checkpoint where the others store an alias, so the files would differ in kind and not in content. Log: `.scratch/experiments/place-quality/determinism.log`.

## Detailed placement defaults

`--place-sweep adaptec1 adaptec2 adaptec3 adaptec4`: the flow up to `place.legalize` once per design, then `place.detailed` once per setting on the same legal placement. Inputs: the four ISPD 2005 designs, release build, 16 threads, base `4ccaaf5c`. HPWL is relative to the base setting of the same design, `default`: `rounds` 10, `min_gain` 0.001, `candidates` 16, `ism_window` 8 (the defaults), the rest as now (74710059, 81817714, 196902121 and 182935361 DBU after detailed placement); the tables give the mean over the four. Times are the mean wall time of the `detailed` step, on a host whose load average ran between 16 and 68, so they order the settings roughly and are not results. Logs: `sweep-one-knob.log` and `sweep-combined.log` in `.scratch/experiments/place-quality/`.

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

The least HPWL is `rounds` 20, `min_gain` 0.0001, `candidates` 64, `ism_window` 16 (0.33 percent under the base setting; per design 0.99624, 0.99836, 0.99661 and 0.99560), within 0.01 percent of 40 passes without a stop at half the time. It is the measured alternative and not the default (the owner decision on [Placement quality](/design/placement/placement-quality/)). The cost is a `detailed` step two to ten times as long at different loads (bigblue4 70 s to 276 s, about 4 times; bigblue2 13 s to 136 s, about 10 times, at load 63). If quality is preferred over time later, set these four knobs; `min_gain` 0.0005 alone gives 0.1 percent for 1.1 times the time of the base setting.

## Order of the detailed placement passes

*The ISPD 2005 flow* (`cargo xtask bench ispd2005 --place adaptec1 bigblue1`, release build, `bench/flows/ispd2005.toml`: `place.global`, `place.legalize`, `place.detailed`, `place.check`, all knobs at their defaults, and for the run without matching `place.dp.ism = false` on the `detailed` step). Inputs: the ISPD 2005 adaptec1 and bigblue1 files. The machine was shared (the one-minute load average was between 6 and 19 during the runs), so the times are upper bounds and differ from run to run. `hpwl.pl` agrees with our HPWL to the printed precision and `legal2.pl` reports 0 errors of every type, on all four runs. The ratio is to [@dp19, Table 2, p. 6], DREAMPlace after detailed placement (adaptec1 73.30e6, bigblue1 89.43e6):

| Benchmark | HPWL after legalisation | Detailed placement | HPWL after detailed (`hpwl.pl`) | Gain | Passes | `detailed` time | Ratio to DREAMPlace |
| --- | --- | --- | --- | --- | --- | --- | --- |
| adaptec1 | 75573314 | no matching (re-ordering, swap, re-ordering) | 74837283 | 0.97 percent | 4 | 4.5 s | 1.0210 |
| adaptec1 | 75573314 | matching first, then swap, then re-ordering | 74768774 | 1.06 percent | 4 | 6.5 s | 1.0200 |
| adaptec1 | 75573314 | ABCDPlace order (default) | 74723521 | 1.12 percent | 4 | 8.0 s | 1.0194 |
| bigblue1 | 90880680 | no matching (re-ordering, swap, re-ordering) | 90250182 | 0.69 percent | 3 | 4.2 s | 1.0092 |
| bigblue1 | 90880680 | matching first, then swap, then re-ordering | 90199194 | 0.75 percent | 4 | 5.1 s | 1.0086 |
| bigblue1 | 90880680 | ABCDPlace order (default) | 90191366 | 0.76 percent | 3 | 7.2 s | 1.0085 |

The order of ABCDPlace is the best on both designs, by 0.06 percent and 0.01 percent of the length against matching first. Matching takes 0.15 percent (adaptec1) and 0.07 percent (bigblue1) off the length of the same stages without it, for a time of about 1.5 to 2 times. The one-knob runs on adaptec1 (one run each) used matching first and did not yet exclude cells with no net, so their lengths do not compare with the current flow: `ism_size` 30, 100 and 300 give 74831848, 74774632 and 74774296; `ism_window` 16 gives 74805030 (slower); matching after swap and re-ordering instead of before gives 74834257. So the defaults stay; the size matters little above 100, as NTUPlace3 and ABCDPlace say [@ntuplace3; @abcdplace20]. The sweep over four designs is on [Placement quality](/design/placement/placement-quality/).

## Global placement iterations

ISPD 2005, `nix develop .#bench -c cargo xtask bench ispd2005 --place adaptec1 bigblue1` (release build, 16 threads on a shared host, default knobs, flow read, global, legalize, detailed, check, write):

| Benchmark | Iterations | Final overflow | Backtracks per iteration (0 / 1 / 2) | Work units | HPWL after GP | HPWL after LG | After DP (`hpwl.pl` = ours) | Table, after DP | Ratio | GP time |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| adaptec1 | 364 | 0.0995 | 349 / 15 / 0 | 861938532 | 72.31e6 | 75.52e6 | 74.71e6 | 73.30 | 1.019 | 15.4 s |
| bigblue1 | 417 | 0.0995 | 411 / 5 / 1 | 1184693247 | 88.28e6 | 90.25e6 | 89.81e6 | 89.43 | 1.004 | 20.7 s |

With the density term of the preconditioner in our units (`lambda q_i`, without the bin size) the same flow gave adaptec1 384 iterations, 75.57e6 after LG and 74.72e6 after DP, and bigblue1 451 iterations, 90.88e6 and 90.19e6. `legal2.pl` finds no error and every written node is `N`. The table column is [@dp19, Table 2, p. 6] (DREAMPlace, after NTUplace3 detailed placement; RePlAce 73.26 and 89.85 in the same table). [@eplace15, Table II, p. A:26], gives 74.63 and 90.99 for ePlace-Nes-Pre after detailed placement. [@eplace15, Fig. 11, p. A:24], stops adaptec1 at iteration 286. At most two backtracks in an iteration (mean 0.041 and 0.017; [@eplacems15, p. 8] reports 1.037 on its benchmarks), so `max_backtracks = 10` is five times the observed maximum and only bounds a pathological case. Peak resident memory 1.82 GB (adaptec1) and 1.21 GB (bigblue1). The `max_backtracks` and `z_step` measurements on [Global placement](/design/placement/global-placement/) were made with the preconditioner without the bin size. `--contest-check adaptec1` also finds our `place.check` HPWL equal to `hpwl.pl` on the original (104924229) and the derived (2216589086) `.pl`.

## Movable macros

ISPD 2005 with movable macros, `nix develop .#bench -c cargo xtask bench ispd2005 --place bigblue3` and `--place bigblue2` (release build, default knobs, flow read, global, legalize, detailed, check, write, on a shared host). bigblue3 is the only benchmark of the suite with movable macros (2485; [@eplace15, Table I, p. A:26]); bigblue2 has 23084 fixed macros and none movable, so it runs the plain solver and checks that path after the change.

| Benchmark | mGP iterations, overflow | mLG iterations, HPWL after | cGP iterations, overflow | HPWL after LG | After DP (`hpwl.pl` = ours) | Tables after DP | Ratio to DREAMPlace [@dp19] | Global step |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| bigblue3 | 468, 0.0999 | 1, 3.130e8 (mGP 3.120e8) | 64, 0.069 | 348.09e6 | 330.22e6 | DREAMPlace [@dp19] 303.99; RePlAce 298.61; ePlace [@eplace15] 308.77 | 1.086 | 97 s |
| bigblue2 | 372, 0.0997 | none | none | 143.43e6 | 141.27e6 | DREAMPlace [@dp19] 136.69 | 1.034 | 92 s |

`legal2.pl` finds no error on either and every node is `N`. The tables: [@dp19, Table 2, p. 6] (DREAMPlace column, after NTUplace3 detailed placement), RePlAce [@replace19, Table V, p. 11] (RePlAce-ds on ISPD 2005; its best known is 306.94), [@eplace15, Table II, p. A:26] (ePlace-Nes-Pre). [@eplacems15, Table II, p. 12] gives 284.39 for its BIGBLUE3, which is the MMS version with all 2549 macros free, a different benchmark. bigblue3 is 8.6 percent above DREAMPlace [@dp19]; cGP raises the HPWL from 3.13e8 to 3.38e8 while it spreads the cells to 0.07, and legalisation adds 3 percent. The bigblue2 row was measured with the preconditioner without the bin size; bigblue2 has no movable macro.
