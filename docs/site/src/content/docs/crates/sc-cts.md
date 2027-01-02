---
title: sc-cts
description: Clock tree builders on plain data, sinks and a delay model in, a buffered, embedded tree out.
---

Layer 3. It may use any crate of a lower layer.

`sc-cts` owns the clock tree builders. It holds:

- the `TreeBuilder` trait (sinks with offsets and limits in, a buffered, embedded tree out) and its two implementations: `LevelCluster`, the default, and `GreedyDme`,
- the `DelayModel` trait of the inner loop and `Linear`, straight-line delay and slew per clock cell,
- the merging regions of deferred-merge embedding, the zero-skew tapping point and the leaf clusters,
- `evaluate`, the Elmore figures of a built tree (latency per sink, skew, slews, loads, wire, buffers),
- the knobs `cts.*` and `cts.cluster.*`,
- the codes (prefix `CTS`).

It reads no design and no timer. `sc-app` traces the trees, characterises the clock cells through the timer, commits the buffers and writes the clock tree record of `sc-ctree`. It depends on `craft-api`, `craft-core`, `craft-kernel` and `rstar`.

Design page: [Tree building](/design/cts/tree-building/).
