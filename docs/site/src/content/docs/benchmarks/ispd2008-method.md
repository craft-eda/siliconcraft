---
title: ISPD 2008 global routing, method
description: The ISPD 2008 global routing suite, the commands that run it as a whole or one stage at a time, and the per-stage figures of the global router.
sidebar:
  order: 29
---

## Inputs

The suite is the 16 benchmarks of the ISPD 2008 global routing contest [@ispd08gr] in the contest `.gr` format. They and the contest script `eval2008.pl` come from nix (`nix/ispd2008.nix`, `nix/ispd2008-eval.nix`, `SC_ISPD2008` and `SC_ISPD2008_EVAL` in `nix develop .#bench`). The contest pages state no licence, so the files are fetched by hash and never copied into the repository; the script is only run as a `perl` process.

The reference is NTHU-Route 2.0 [@nthuroute2-10]: final total overflow and wirelength per design (`bench/reference/ispd2008.toml`, one source per row). Only the final result of that router is pinned, so the reference row of the stage table is the end of the last stage. The gate on the whole run is on [Global routing](/design/routing/global-routing/#the-ispd-2008-contest-gate).

## Stages

The global router runs three stages, each on the result of the one before.

| Stage | What runs | What the figures are |
| --- | --- | --- |
| `initial` | Pattern routes: the first pass, then the rip-up pass of the estimate | The routes the maze starts from |
| `main` | Rip-up and reroute by maze under negotiated congestion, up to the main bound or the share of overflowed pairs | The best state of the stage |
| `refine` | The refinement stage on what the main stage kept | The best state of the run, which is the result |

The choice of layers is not a stage: the maze searches all layers of a net at once, so a route has its layers when the stage that made it ends. A separate layer handling is not in the router today and has no row.

After each stage the command computes the contest figures in process from the routes at the end of the stage, with the definitions of the script on the capacity of the file: each straight segment takes the width plus the spacing of its layer from every edge it crosses, an edge below zero is overflowed.

| Column | Meaning |
| --- | --- |
| `pairs` | Edges, per layer, with demand above capacity |
| `TOF` | Total overflow in the units of the file (`Tot OF` of the script) |
| `MOF` | The largest overflow of one edge (`Max OF`) |
| `WL` | Wire length in tiles, a via level counting one tile |
| `vias` | Via levels |
| `iter` | Iterations the stage ran |
| `wall s` | Wall time of the stage |

For the final routes the script runs as well and the command fails when its three numbers differ from the in-process ones.

Per iteration the router's own figures go to a TSV (below): the pairs, the overflow in wires, the wire length estimated from the demand, the vias and the nets rerouted. They are in router units and follow the stage rows only in trend; the stage rows are the contest figures.

## Commands

All inside `nix develop .#bench`. The harness is `xtask-stack/src/ispd08.rs` and `xtask-stack/src/ispd08/stage.rs`.

| Command | What it does |
| --- | --- |
| `cargo xtask bench ispd2008` | The 16 designs through all stages, the stage table, the contest script on the final routes and the gate. |
| `cargo xtask bench ispd2008 --quick` | The fast set: `adaptec2`, `adaptec4`, `newblue1`, `newblue2`. |
| `cargo xtask bench ispd2008 --only NAME[,NAME]` | These designs. |
| `cargo xtask bench ispd2008 --to-stage main` | Stops after the main stage; no script, no gate. |
| `cargo xtask bench ispd2008 --from-stage refine` | Loads the state saved at the end of `main` and runs `refine` only. |
| `cargo xtask bench ispd2008 --engine nthu` | The `nthu` engine of `route.global`. The `main` row is the plane at the end of the main stage after the layer assignment, the `refine` row the plane after the refinement stage after it (the contest figures of the routes on layers); the iteration files hold the 2D wire length and overflow of the plane, and the last row of the refinement file is the assigned routes. There is no `--from-stage` other than `initial`: the plane is not kept in a saved state. The final row is checked against the script as for `maze`. |
| `cargo xtask bench ispd2008 --curve` | Also prints the overflow after each iteration of the engine. |
| `cargo xtask bench ispd2008 --read-only` | Reads the designs and prints their size. |

`--state-dir DIR` (default `target/bench/ispd2008`) holds, per design:

- `<design>.<stage>.state`: the routes of every net and the margin counts at the end of the stage, in a binary form that is checked on reading;
- `<design>.stages.tsv`: the stage rows; a run of one stage replaces its row and keeps the others;
- `<design>.<stage>.iters.tsv`: the router's figures of each iteration of the stage.

A stage that starts from a saved state starts from the state the stage before kept. The whole run goes on from the last iteration of the main stage, which can differ from its best, so a resumed `refine` may end elsewhere than the same stage of a whole run; two resumed runs are equal. The pattern routes are built again to get the pins of each net; the routes themselves come from the file.

To work on one stage, run the stages before it once, then run the stage alone as often as needed:

```
cargo xtask bench ispd2008 --quick --to-stage main
cargo xtask bench ispd2008 --quick --from-stage refine
```

## Baseline

The router as of this page, default knobs, default thread count, one design per process on a host shared with other jobs. The reference row is the final result of NTHU-Route 2.0.

```text
design     stage      pairs       TOF    MOF          WL      vias  iter   wall s
adaptec1   initial    68602    421784    108     5438008   1988845     0      6.0
adaptec1   main         190       380      2     6044254   2203161    48    787.8
adaptec1   refine         0         0      0     5997114   2184731     1     16.3
adaptec1   ref            -         0      -     5344000         -     -        -
adaptec2   initial    39338    282648    144     5388527   2129109     0      9.2
adaptec2   main         215       436      4     5407308   2018209    26    165.5
adaptec2   refine         6        12      2     5391377   2010896     4     23.8
adaptec2   ref            -         0      -     5229000         -     -        -
adaptec3   initial   175784   1083216     80    13279412   3819106     0     36.3
adaptec3   main         633      1272      4    13452443   3714659    15    641.3
adaptec3   refine         0         0      0    13430469   3703867     4     20.8
adaptec3   ref            -         0      -    13101000         -     -        -
adaptec4   initial    70788    361682     82    12778274   3783590     0     21.8
adaptec4   main         565      1158      4    12607726   3523962     7     99.3
adaptec4   refine         2         4      2    12605888   3519994     4     13.3
adaptec4   ref            -         0      -    12169000         -     -        -
adaptec5   initial   129117   1087036    126    15540810   5598486     0     26.4
adaptec5   main         409       832      4    16922954   6107406    50   1126.7
adaptec5   refine         0         0      0    16681423   5958451     6     38.4
adaptec5   ref            -         0      -    15538000         -     -        -
bigblue1   initial    56544    432506     80     5654526   2156974     0     10.4
bigblue1   main         536      1080      4     6727594   2657948    50   1300.2
bigblue1   refine         1         2      2     6450284   2478799     6    123.3
bigblue1   ref            -         0      -     5595000         -     -        -
bigblue2   initial   136554    679616     88     8544952   3849973     0      4.0
bigblue2   main         590      1190      4     9628420   4602267    47    304.2
bigblue2   refine       150       358      6     9558251   4554380    10     67.7
bigblue2   ref            -         0      -     9059000         -     -        -
bigblue3   initial    66381    482666     74    13200364   5411073     0     18.7
bigblue3   main         440       904      4    13346452   5387674    21    149.2
bigblue3   refine       102       306     10    13331748   5380315     9     36.1
bigblue3   ref            -         0      -    13068000         -     -        -
bigblue4   initial   132026   1325348    196    21569559   9733885     0     25.2
bigblue4   main         295       606      4    24146944  11474730    50    671.2
bigblue4   refine       104       496     14    24059563  11438640     9     58.8
bigblue4   ref            -       160      -    23090000         -     -        -
newblue1   initial    40359    171306     48     4747230   2381347     0      3.4
newblue1   main         613      1228      4     4874871   2388919    40    374.1
newblue1   refine       271       712      8     4859436   2383442    10     71.5
newblue1   ref            -         0      -     4653000         -     -        -
newblue2   initial    36919    181094     48     8144526   3481474     0      4.9
newblue2   main         253       520      4     7738761   3013432     8     47.2
newblue2   refine         0         0      0     7737109   3010618     1      2.5
newblue2   ref            -         0      -     7570000         -     -        -
newblue3   initial    87775    700838   1438    10868590   3431632     0     34.2
newblue3   main        3663     42580    940    11022051   3270106    14    611.5
newblue3   refine      1083     34114   1584    10952930   3216051     9    562.7
newblue3   ref            -     31454      -    10653000         -     -        -
newblue4   initial    89300    567752    112    13245915   5206752     0      8.5
newblue4   main         460       926      4    13719770   5149198    50    413.3
newblue4   refine       180       494     10    13664319   5118477     5     28.4
newblue4   ref            -       138      -    13046000         -     -        -
newblue5   initial   136953   1169258    148    24111323   9571616     0     19.2
newblue5   main         479       966      6    24086452   8962282    31    479.1
newblue5   refine        65       160      6    24012564   8927554     6     39.7
newblue5   ref            -         0      -    23158000         -     -        -
newblue6   initial   131889   1106748     76    17531195   7613467     0     11.8
newblue6   main         234       492      4    18724335   8008372    41    506.9
newblue6   refine         0         0      0    18587234   7951984     1     11.1
newblue6   ref            -         0      -    17689000         -     -        -
newblue7   initial   195172   1802842    476    33410047  15368124     0     29.4
newblue7   main        1667      3382      6    36087345  17066557    50   1243.5
newblue7   refine       593      1936     16    35825784  16879643    10    195.2
newblue7   ref            -        54      -    35522000         -     -        -
```

The load average of the host went from 4 to 130 during the run (other jobs), so the wall times are an order of magnitude figure; the other columns do not depend on the load or on the thread count. The designs that the reference routes without overflow and the router leaves with overflow after `refine`: `adaptec2`, `adaptec4`, `bigblue1`, `bigblue2`, `bigblue3`, `newblue1`, `newblue5`. On `newblue1`, `bigblue2` and `bigblue4` the `main` stage runs to its stop with 450 to 600 pairs and `refine` removes about half of them.
