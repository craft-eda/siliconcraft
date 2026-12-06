---
title: Buffered-net model, method
description: The buffered-net model of the timer against the real buffer trees of the stage buffer, on corpus designs, binned by length, fanout, driver slew and drive class.
sidebar:
  order: 28
---

`cargo xtask bench buffered-model [--design ID] [--kit sky130] [--point trial|committed] [--set NAME=VALUE] [--no-repair] [--sweep DIR] [--threads N] [--out DIR]` compares the buffered-net model of the timer (`timing.buffered`, see [sizing and buffering](/design/frontend-and-synthesis/timing-driven/sizing-and-buffering/)) with the buffer trees that the stage `buffer` builds. The designs are `cva6.default` and `snitch_cluster.minimal` of the [corpus](/benchmarks/corpus-method/) on sky130, with `timing.delay_calc = correlate` and the wire RC of the kit. It needs `nix develop .#synth`, runs in a release build and is not part of CI.

## Measurement points

Both come from checkpoints of the corpus place-and-route flow ([corpus placement, method](/benchmarks/corpus-pnr-method/)), which the command runs up to the step it needs.

| Point | Checkpoint | Placement | Real side |
|---|---|---|---|
| `trial` | `ties`: the unbuffered netlist, the input of the stage `buffer` | the trial placement of the stage `buffer` | the reference entry point: the trees of the stage `buffer`, and as a second column its repair rounds |
| `committed` | `global`: global placement of the netlist with its trees taken out (`remove_buffers`) | the committed placement | the same entry point, new buffers placed where the trees put them |

The reference entry point (`sc_cmd_timing::reference::measure`, hidden) loads the checkpoint into a database of its own and never takes the caller's: a dropped transaction still moves the high-water marks and keeps its names. It reads every net of the unbuffered design through a timer without the model and with each variant of the model, runs the internals of the stage `buffer` on that database, builds a timer on the result and reads the same original driver and sink pins. The database is dropped on return. It is not a `BufferedModel`: the trait has no net key.

## What is read

For each original net with a driver and a sink, not constant and not on the clock network, and for each sink: the late delay from the original driver output pin (the hop, without the driver's own stage) and the slew, on each edge. The join is by position, which is the order of the sinks of the original net. Per net: the slew at the driver, the worst late slack at the driver pin, the buffers and their area (the model's count, or the buffers below the driver in the real timer), whether the model takes the net, whether the real side built a tree, and whether the repair resized the driver. Per design: the late slack of every endpoint.

## Output

One JSON row per design and point in `target/bench/buffered-model/`. Everything but the times is deterministic. Per variant, over the sinks of the nets that the model takes and the stage `buffer` built a tree for:

- the signed delay error (model less real, on the edge with the larger real hop) and slew error, binned by path length in optimal spacings of the best cell (0 to 1, 1 to 2, 2 to 4, 4 to 8, above 8), by fanout (1, 2 to 8, 9 to 32, 33 to 128, 129 to 1000, above 1000), by the slew the model hop was computed at over the steady slew of the best cell (no slew apart), and by drive class, which is the quartile of the largest load the Liberty file allows on the output pin of the driver (ports and pins with no limit apart); per bin the count, the median in ps, the median and the 90th percentile and maximum of the absolute error relative to the real hop (floored at 1 ps), and Spearman's rho;
- the worst, second- and third-worst sink of each net apart;
- the long two-pin nets (fanout 1, above 4 spacings) apart, with the share the model overestimates;
- buffers and area, model against real;
- the jump at the selection switch: for the nets the model takes without a buffer (its `k = 0` path, where both sides time the same driver stage), the worst hop against the unbuffered timer's, binned by the longest path of the net;
- the nets the model takes and the stage `buffer` built no tree for, the nets with a tree the model does not take, and the nets whose driver the repair resized (left out of the tables and shown apart), each with the error of its hop;
- the ranking of the nets by worst slack at the driver (rho, and the overlap of the 1 % and 5 % most critical nets), for the model on the unbuffered design against the real trees, and for the timer without the model as the baseline;
- the endpoint slacks joined by name (rho, median error, WNS, TNS, violating endpoints);
- the selection: precision and recall of the nets the model takes against the nets with a real tree;
- the points of [@alpert06] next to ours for the same classes: two-pin nets under 1 % (p. 1142), random multi-sink nets 0.8 to 1.1 % (p. 1145), industrial nets 5.2 % (p. 1146). Theirs are against van Ginneken under Elmore delay with one ideal buffer; ours (the variant `all`) are against the trees of the stage `buffer` under the timer's delay calculation, so the numbers are not the same measurement;
- the times (trial placement, the timer without the model, the reference run) and the load average.

The variants are `chain_branch` (the default), `chain_gain`, `all`, `all_isolate`, `all_limit`, `all_continuous`, `cluster_tree` and `all_bound`: the model made of the repeater chain with the branch rule, with the gain depth, with both; the branch rule `isolate`; the slew rule `limit`; the continuous gain depth; the cluster tree; and the strip bound in place of the Steiner tree.

## Gate

`bench/reference/buffered-model.toml` names, per design and point, the variant that is gated and its limits: for each bin of the delay error by length and by fanout with at least 30 sinks, rho at least `rho_min` and the absolute median relative error at most `median_rel_max`; and for the ranking of the nets, the rho and the overlap of the top 1 % and 5 %. The gate form is that of [timing correlation](/design/timing/timing-correlation/) (rho at least 0.9 and a median error limit). `--set` prints the numbers and skips the limits.

## What would change it

A new variant is a new entry of the list in `xtask-stack/src/buffered/mod.rs`. A change of the model's defaults changes the gated variant in the limits file.
