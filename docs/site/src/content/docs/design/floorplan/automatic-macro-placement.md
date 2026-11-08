---
title: Automatic macro placement
description: The interface of the macro placers, the hierarchical placer of the Hier-RTLMP family, and how it compares with the reference flow.
---

## Decision

**One interface, several placers, chosen by name.** `floorplan.place_macros` places every block instance (LEF `CLASS BLOCK`) that is not fixed and fixes it. The placer is the required parameter `placer`; no placer is the default, because no single published method wins on every design and metric (the survey behind this page found each method best on a different metric, flow or design). The halo and the channel are required too (`halo_um`, `channel_um`): they are kit data, not tool policy.

The interface is `sc_macro::Problem` and the trait `sc_macro::Placer`. `Problem::build` reads the snapshot once; every placer gets the same problem and returns one corner and one orientation per macro, in problem order:

| Problem field | What it is |
| --- | --- |
| `outline` | the core, the box of the rows |
| `grid` | the manufacturing grid; every corner is a multiple |
| `halo`, `channel` | the levers, in DBU |
| `masters` | per master: size, the upright orientations its `SYMMETRY` allows, the signal pin shapes nearest each side |
| `macros` | the block instances that are not fixed: instance, master, model object, scope |
| `obstacles` | fixed macros grown by their keep-outs, and the hard placement blockages |
| `scopes`, `obj_scope` | the logical hierarchy that the flatten recorded (`HierRecord`), with the standard cells and their area directly in each scope, and the scope of every object |
| `model` | the placement model of the netlist (`sc_place::PlaceModel`): objects, nets, pins |

`Problem::keepout` is the one keep-out rule: a side of a macro with signal pins keeps half the channel of its direction free (at least the halo), any other side the halo. Two macros whose pin sides face each other are then a channel apart, two backs two halos apart. This is the pin-aware channel rule of the reference implementation, which gives a side with pins half the minimum channel and the other sides the minimum spacing [@openroad-mpl-code]; the reference flow turns it on whenever a channel is set [@orfs-macro-place]. `sc_macro::verify` checks every result (`MAC0005`: one placement per macro, on the grid, upright and allowed, inside the core, no overlap with another macro or an obstacle) and the command then runs the checks of the manual placement (`floorplan.place_macro`) before one transaction fixes the macros. A placer never changes the database. Macros stay upright (`N`, `FN`, `FS`, `S`): Hier-RTLMP keeps the orientation of the poly [@hier-rtlmp-arxiv, p. 3] and the reference implementation allows those four [@openroad-mpl].

```mermaid
flowchart LR
  snap["snapshot"] --> build["Problem::build"]
  build --> pl["placer (by name)"]
  pl --> ver["verify, manual placement checks"]
  ver --> tx["one transaction, macros fixed"]
  tx --> halo["floorplan.macro_halos"]
```

**The placer `hier`, of the Hier-RTLMP family, one level.** It follows the structure of Hier-RTLMP [@hier-rtlmp-arxiv] at one level of clusters, which is what the reference implementation runs on our designs (fewer than 15 macro masters force one level [@openroad-mpl-code]):

1. *Clusters from the logical hierarchy.* From the top down, a scope with more standard cells or macros than the maximum is dissolved into its children and its own cells form a cluster; any other scope is a leaf cluster with its whole subtree (Hier-RTLMP Algorithm 3). The thresholds are those of the reference implementation for one level and a coarsening ratio `r`: from `max(floor(cells / r), 1000)` to five times that many cells, from `max(floor(macros / r), 1)` to five times that many macros [@openroad-mpl-code]. Leaves below both minimums under one parent merge into one cluster with that parent's own cells. Hier-RTLMP merges small clusters by connection signature and bipartitions a leaf above the maximum; neither is done here. Each cluster gives a soft block (its cells) and one hard block per master of its macros, as Hier-RTLMP groups the macros of a cluster by footprint (Algorithm 2, lines 14 and 15).
2. *Tiles.* The macros of a hard block form a tile of `r` rows by `c` columns, every tiling that fits the core one shape of the block. Every other row is mirrored about x and every other column about y, so neighbours stand back to back or pin side to pin side; four patterns choose whether the first row and the first column are the mirrored ones. Neighbours are spaced by their keep-outs. The block of a tiling holds its largest pattern, so any pattern and any mirror of the whole tile keep every spacing.
3. *Sequence pair annealing.* All blocks are packed from a sequence pair [@murata-seqpair]: before in both sequences is left of, after in the first and before in the second is below, and the packing is the longest path in each constraint graph, computed in `O(n^2)` [@murata-seqpair, p. 1521]. The moves and their probabilities are those of Hier-RTLMP (swap in the first sequence 0.3, in the second 0.3, in both 0.3, a new shape for one block 0.1) [@hier-rtlmp-arxiv, p. 8], with 200 temperature steps of 500 moves, a first acceptance of 0.9 and a last temperature of 1e-10 [@hier-rtlmp-arxiv, p. 8]. The cost is the weighted sum of Hier-RTLMP's Eq. 2 without guidance, blockage and notch: area 0.1, wirelength 100, outline 100, boundary 50, the defaults of the reference implementation [@openroad-mpl]; each term is divided by its mean over the first step of moves and the first temperature makes the mean cost change accepted with probability 0.9, as the reference implementation does [@openroad-mpl-anneal]. The outline term is the width and height beyond the core, summed, one of the fixed-outline objectives of Adya and Markov [@adya-markov-fixed-outline, p. 1129]. The wirelength term is the half-perimeter wirelength of the nets bundled by the clusters they touch (a soft block at its centre, a macro at the centre of its place in its tile); nets with more than 50 pins are left out [@openroad-mpl].
4. *Dead space sweep.* The soft blocks share the core less the tiles, the obstacles and a dead space, by the area of their cells. The dead space goes up from 0.05 in steps of 0.05 until a run fits the core, as in Hier-RTLMP [@hier-rtlmp-arxiv, p. 10]. Each value runs 10 annealing runs, Hier-RTLMP's multi-start with 10 threads [@hier-rtlmp-arxiv, p. 9]. Fixed-outline annealing fails often [@adya-markov-fixed-outline, p. 1131], and the sweep and the starts are how this placer meets that.
5. *Pusher, patterns and flips.* Each tile moves along each axis to the nearer core edge when that edge is closer than one macro and nothing stands in the way, the rule of the reference implementation [@openroad-mpl-pusher]; its keep-out on that side then lies outside the core. Each tile then takes the pattern and the mirror of the whole tile that faces no pin side to a core edge closer than half the channel and gives the least half-perimeter wirelength of the nets of its macros with their real pins (Hier-RTLMP flips all macros of a cluster; the reference implementation flips whole rows and columns after placement with pin-aware channels [@openroad-mpl-rtlmp]). The cva6 memory views have nearly all signal pins on one edge, so this decides which way they face.
6. *Grid.* Every corner is rounded to the manufacturing grid.

A design that does not fit is `MAC0004`: the message names the tiles, the core, the smallest excess a run reached and the levers (a lower utilisation or another aspect ratio in `floorplan.init`, a smaller channel or halo).

**Parallel and deterministic.** The bundling of the nets is parallel over fixed chunks of nets and objects. The annealing runs of one dead space value run in parallel (`sc_kernel::try_map`), each serial on its own random stream (`Env::rng`, task key fixed by the sweep value and the start); the run kept is the one that fits with the least cost, the lowest start on a tie. The work of a batch is charged before it starts. Positions are integer DBU; costs are `f64` summed in a fixed order with `libm`. So the result is the same at any thread count, which `tests/it/place_macros.rs` checks at 1, 8 and 16 threads. Serial parts: the clustering (the size of the logical hierarchy), the merge of the bundled nets (the nets that cross clusters, sorted once) and the pusher and flips (the pins of the macro nets, a few times); each is small next to the annealing. Peak memory is the problem (the placement model) plus, per thread, one annealing state of the blocks and nodes, which is independent of the design size.

**The direction-aware term is off.** On a stack whose layers above the macros run in one direction (sky130 keeps one free layer above the memory obstructions), a wide macro away from the bottom and top edges cuts the vertical routes across its width. `floorplan.macro_hier.wide_weight` adds, per tile, its width times its distance from the nearer of the bottom and top edges. It is our own and not published, so it is off (0) until a measurement here says otherwise.

**Crates.** None fits (checked on crates.io for the survey, 2026-11-07): the annealing crates (`simulated_annealing` 0.2.1, `anneal-core`, `frostfire`, `argmin` 0.11) take neither moves over permutations nor our task-keyed random streams and work charges, and no crate implements the sequence pair or a B*-tree. The annealer is a few hundred lines here, as macro legalisation's is in `sc-place`. Partitioning (`mt-kahypar`, `metis`) is not needed at one level.

## Evidence

The command tests (`crates/sc-app/tests/it/place_macros.rs`) run the placer on a generated sky130 design of 1200 cells with blocks of 40 by 54.4 um whose one pin is on the bottom edge: twelve macros end fixed, upright, on the grid, inside the core, at least two halos apart and the same at 1, 8 and 16 threads; no pin side faces a core edge closer than half the channel (taking out that rule fails the test); the cells then place legally around them. A channel wider than the core is `MAC0004` with the levers in the message and changes nothing; a negative halo is `MAC0001`; a design without macros is the note `MAC0003`.

## Revisit when

- Another placer behind the interface beats this one on the same designs, or a design needs more than one level (more masters, hundreds of macros): add levels, the signature merge and a partitioner for flat leaves.
- The wide term or the dataflow term of Hier-RTLMP changes a gate number when measured.
