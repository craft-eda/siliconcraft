---
title: Bookshelf masters
---

## Decision

A Bookshelf design has no cell library: each node has its own size and each net pin its own offset. `sc_io::bookshelf::masters` groups the nodes into masters, and `sc_libbuild::source` turns the masters into a synthetic library source for `build_synthetic`.

- Two nodes share a master when their size, kind and ordered pin list are equal. A pin list is the net pins of the node in `.nets` order, each with its direction and offset; a missing offset is `(0, 0)`. A node listed twice on a net has two pins.
- Masters are numbered by their first node in `.nodes` order and named `m<k>`. Master pins are named `p<i>`, `i` counted in Bookshelf order. `Masters::pin_of[n][k]` gives `i` for pin `k` of net `n`. A library sorts pins by name, so `p10` comes before `p2` there; the loader maps through the pin name, not through the position. A pin on a node that `.nodes` does not list gets `Masters::UNKNOWN_NODE`, which the loader reports.
- A node with more than 65535 pins is `BKS0110`, because a library master numbers its pins with 16 bits.
- Kinds map to classes: a movable node is `Core` with the core site; `terminal` is `Block` and `terminal_NI` is `Cover`, both without a site.
- One Bookshelf unit is one micron. Knobs `lib.synthetic.scale` (database units per Bookshelf unit, at least 2, default 2) and `lib.synthetic.unit_delay_ps` (default 1.0 ps) are hashed into the `.sclib` input hash. Their provenance is `proposed`.

A library set built from this source lives in memory only: it has no `.sclib` file, so a checkpoint of a design that uses it cannot be reloaded (`DB0107`; see "Library sets"). This page does not solve that. The caller either writes the synthetic library to a file and loads it from there, or the checkpoint step refuses designs with an in-memory set.

## Evidence

- The synthetic library rule is spec section 4.1: one routing layer without R or C, one core site, unit delay on every input to output pair.
- A scale of 2 is the smallest that keeps pin positions exact: a pin offset is measured from the node centre, so its position in the master is `size/2 + offset`, which is a half unit when a size is odd. The unit delay is a relative scale only; no timing-driven result in this repository depends on its value.
- Counts, from the reader's unit-test design (4 nodes, 2 nets, 5 pins): 4 masters, one per node, because every node has a different size, kind or pin list. The ISPD 2005 numbers are measured when those benchmarks are wired into the tests.

## Revisit when

- A placer needs per-node pin names or per-instance offsets: masters then lose the grouping or the loader keeps a side table.
- The `proposed` knob defaults are measured or taken from a publication.
- Checkpoints of designs with in-memory library sets must reload (#79 or its own issue).
