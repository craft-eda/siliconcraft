---
title: Clock tree suites
description: The benchmark sets pinned for clock tree synthesis.
sidebar:
  order: 25
---

The comparison harness `bench cts-compare` runs our tree and the reference tree on the same placement and times both with the same external timer (method on [Clock tree verification](/design/cts/verification/)); its first numbers, on the corpus Ibex, are on [Tree building](/design/cts/tree-building/). No result file is recorded yet. This page pins the sets the gates of clock tree synthesis run on.

## Sets

| Set | Use |
|---|---|
| sky130 `ibex-small`, the PULP corpus designs and the largest pinned design, placed and legalised by us | All stages on a real PDK |
| The same designs with OpenROAD's tree | Timer correlation in propagated mode; the baseline of the build and refine gates |
| ISPD 2009 and 2010 CTS contests [@ispd09cts; @ispd10cts] | Build and refine against published results [@contango10; @lkm10; @shih10]; the DME against level-clustering builder experiment |
| Synthetic designs with 0.5 and 2 million sinks | Run time and memory targets; no quality gate |

The gates per stage, with their thresholds, are on [Clock tree verification](/design/cts/verification/#gates-per-stage). The contest evaluator is used if an archived copy is found, else an `xtask` evaluator from the published definitions with ngspice.
