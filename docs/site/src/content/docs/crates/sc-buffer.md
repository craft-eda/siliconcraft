---
title: sc-buffer
description: The buffering that the optimiser and clock tree synthesis share.
---

Layer 2. It may use any crate of a lower layer, and `sc-steiner` as a same-layer exception.

`sc-buffer` owns the buffering that the stage `buffer` and clock tree synthesis share:

- the stage model (`StageModel`: one buffer, or the driver of a net, at a place driving sinks: per edge its load, delay and output slew and per sink the wire delay and slew (`StageDetail`), the estimate as their maxima (`StageEst`), and the wire RC for Elmore delays), the terminals (`Term`), the buffer cell record with its limits resolved for the net and the offsets of its pins (`BufferCell`), the limits of a driver (`DriverIn`) and the knobs of a builder (`BuildKnobs`),
- one level of a tree: the order of the terminals along their Steiner tree or a Hilbert curve and the cut of that order into clusters of one stage each (`cluster`),
- the choice of a buffer for a cluster (`choose`),
- the van Ginneken dynamic program over the Steiner tree of a set of terminals (`vg`),
- the sizes of a cell: the strictly larger cells that can stand for it (`Sizes`).

It reads plain data and `StageModel` only: no timer, no design and no transaction. It has no codes; an error is the diagnostic of the stage model, passed on. It depends on `craft-api`, `craft-core`, `craft-db` and `sc-steiner`. `sc-opt` builds the trees of the stage `buffer` with it, `sc-cts` the net model of `cts.refine`, and `sc-timing` implements `StageModel` with the timer (`StageCalc`).

Design page: [Sizing and buffering](/design/frontend-and-synthesis/timing-driven/sizing-and-buffering/).
