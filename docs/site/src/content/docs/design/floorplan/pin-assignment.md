---
title: I/O pin assignment
description: Automatic I/O pin placement by slot assignment on the current cell placement, its place in the flow, and the measurements behind each choice.
---

## Decision

`floorplan.place_pins` gives every port without a fixed pin one free slot of the pin geometry, by the current placement of the cells, and replaces the pins that are not fixed. It is the slot assignment of the reference pin placer: sections of slots, a greedy step that sends each pin to a section, and an exact assignment per section by the Hungarian method [@bandeira20; @kuhn55; @munkres57]. The flow is data, not tool logic: place the cells without pins, coarsely (to a density overflow of 0.5), assign the pins, place the cells again from there, assign the pins again.

```mermaid
flowchart LR
  fp["floorplan.init pins = none"] --> gp1["place.global (no pins, to overflow 0.5)"]
  gp1 --> a1["floorplan.place_pins"]
  a1 --> gp2["place.global init = current"]
  gp2 --> a2["floorplan.place_pins"]
  a2 --> lg["place.legalize"] --> dp["place.detailed"]
```

- **Slots and rules.** The slots are those of `sc-pins` (`PinRules::grid`, the tracks of the pin layers on the edges, at the minimum spacing, outside the corner keep-out; see [floorplan init](/design/floorplan/floorplan-init/)), less those that the excluded intervals and the fixed pins hold (`Bound::free_slots`) and those behind macros (below). A port may take a slot that `Bound::allows` (its edge interval and layer rule, see [pin rules](/design/floorplan/pin-rules/)) and that is within `max_move_um` of the pin it replaces, if given. Fixed pins stay. No second copy of slots or rules exists.
- **Slots behind macros.** The reference blocks, for every layer, the part of the die edge that a placed block touches, and a blocked slot takes no pin and is not counted in its section [@openroad-ppl-code]. That rule sees only a block on the die edge; a block at the core edge with the core margin in front of it closes the way just as well, and a pin there reaches the core only along the margin and then a channel. Our rule (`sc_pins::Covers`, built by `sc_floorplan::halo::pin_covers`) holds the reference's as the case without a margin: a placed block, grown by its halo (the smallest hard placement blockage that holds its outline), closes the open interval it spans along an edge when the gap from the core edge to it is below one site across that edge (the site height on the bottom and top edges, the site width on the left and right edges), so no cell fits between it and the pin. A closed slot is removed only on the layers the block occupies (the layers of its obstruction and pin shapes; a block with none occupies every layer): a layer above the block's obstructions routes over it, and its slots stay. This is our change of the reference, which blocks every layer. A design without rows uses the pin boundary as the core edge, which is the reference's rule. The removed slots are the note `PIN0074` with the count per edge; too few slots left in front of the macros is `PIN0075`, and a `PIN0038` says how many slots lie behind macros. Removal, not a cost: a cost would still let a crowded edge push pins behind a block, which is the case the rule is for, and the reference removes them too.
- **Cost.** The cost of a slot for a port is the half-perimeter of the box of its anchor and the slot, in doubled DBU so pin centres on half units are exact. With `anchor = "net"` the anchor is the box of the other pins of the port's net at their current places (instance pins and fixed pins of other ports), so the cost is the HPWL of the net with the pin in the slot, the cost of the reference [@bandeira20]. A port whose net has no other placed pin takes the centre of the pin boundary, the reference's rule for pins of unplaced cells (note `PIN0040`).
- **Order.** Groups first, in rule order: a group takes the run of consecutive free slots of one edge with the lowest summed cost, no pin between its ends, and a slot at the position of the one before is passed over, so the run is in strict order along the edge (an ordered group in list order, the direction of the slot numbers; any other in the order of its members' anchors along that edge). Then mirrored pairs: the two free slots across the boundary from each other (`SlotGrid::mirror`) with the lowest summed cost; a pair with one pin placed (fixed or by its group) takes the slot across from it. Then the other ports by `method`.
- **`method = "assign"`.** The free slots of each edge are cut into near-equal sections of at most `section_slots` slots (200, the reference's value, which its log reports as `PPL-0005 Slots per section 200`). Each port, in port order, goes to the section with the lowest cost where the ports of the section and it still have distinct slots that each may use: a matching of ports to slots is kept and grown by an augmenting path inside the section [@kuhn55], so a section counts only the slots of a port's region and layers as its room; when no section takes a port that way, an augmenting path over all sections (each port on it trying the sections in the order of its own cost) moves ports of other sections, and the step fails (`PIN0038`) only when no assignment of the ports to the slots exists. Then each section solves its ports against its slots exactly with `pathfinding::kuhn_munkres_min`, a slot that a port may not use costing more than any sum. The cost of a port in a section is that of its cheapest slot there (the slots next to the anchor's centre on each side, since the cost is convex along an edge), not that of the middle slot as in the reference: our change, measured below. The point of the sections is the cost of the matching, cubic per section instead of over all ports [@bandeira20].
- **`method = "nearest"`.** Each port, in port order, takes its cheapest free slot. It is the baseline of the exact assignment (experiment 2), with a search of `O(log slots)` per port over sorted free slots of each edge.
- **Anchors.** `net` (above, the default and the reference), `centroid` (the mean point of the other pins of the net), `crossing` (where the line from the centre of the boundary through that mean meets the boundary: where a straight route from the core to the net crosses the edge) and `registers` (the box of the register pins that the net reaches through combinational cells: the registers it loads for an input, those that drive it for an output). The register anchor has no published source; it is our own variant, measured below. A port that reaches no register takes the box of its net (note `PIN0041`).
- **Settings.** `method` is required. `anchor` (`net`), `section_slots` (200) and `max_move_um` (none: no limit) take the values in brackets when not given, each with the note `PIN0037`; `section_slots` of 0 and a `max_move_um` that is negative, not finite or not a whole number of DBU are `PIN0039`. Too few free slots for the ports is `PIN0004`; a group, pair or port with no slot it may use left is `PIN0038`, naming it. Everything is checked before the transaction; a failed run leaves the epoch.
- **Facts.** It requires `library`, `netlist`, `floorplan` and `placed`, and invalidates `parasitics`. The cells do not move, so `placed` and `legal` stay.
- **Parallel work.** The anchors are made one port per task, the section costs one port per task, the group runs and pair candidates one start slot per task, and the sections' assignments one section per task, each collected in order, so the pins are the same at any thread count. Serial parts: groups and pairs one after the other (rule order; each search is parallel), the section step (ports times sections, in port order, on costs computed before it in parallel) and the nearest method (port order, a sorted-set search per port). Both are inherently ordered greedy steps and small next to the matching. Peak memory is the free slots, the cost table of ports by sections and one matrix of a section per thread (at most `section_slots` squared entries).
- **Corpus flow.** `bench corpus pnr` runs `floorplan.init pins = "none"`, the taps, `place.global` (`init = "center"`, step knob `place.global.overflow_stop = 0.5`), `floorplan.place_pins` (`assign`, `net`, 200), `place.global` (`init = "current"`, the knob default stop of 0.1), `floorplan.place_pins` again with the same settings, then legalisation and detailed placement (see [Corpus floorplan and placement](/benchmarks/corpus-pnr-method/)).

**Crate choice.** The exact assignment is `pathfinding::kuhn_munkres_min` (MIT or Apache-2.0, already a dependency of `sc-place` for matching): integer costs, rectangular matrices (fewer ports than slots), exact. The Jonker-Volgenant shortest augmenting path solver [@jv87] in the crate `lapjv` 0.3.0 (MIT, maintenance "as-is") needs a square float matrix (dummy rows for a section with fewer ports than slots) and pulls in `ndarray`. Measured on section-sized problems (n ports on m slots of one edge, cost the distance to a target plus a box term, best of 20 runs; host load about 75, so the times are noisy): 100 x 200 Kuhn-Munkres 0.35 ms, `lapjv` 0.50 ms; 150 x 200 0.67 and 0.40 ms; 200 x 200 2.7 and 0.50 ms; 400 x 400 13 and 6.2 ms; 800 x 800 130 and 43 ms; equal optimal costs in every case. At the section size of 200 a whole design needs a few milliseconds either way (the whole step takes 16 to 40 ms on the designs below), so the faster solver does not pay for a new dependency and float costs.

## Measurements

All HPWL in millions of DBU (sky130, 1000 DBU per micron). Unless a table says otherwise, the numbers are our measure (`place.check`, `place.detailed`), which was within 0.04 % of the OpenROAD HPWL procedure on every DEF scored in experiment 6 (measured at commit `3a361bfbe9`, with a check command that has since been removed). Each run is one `siliconcraft run` of the release build at 28 threads; the results are identical at 1 thread.

Setups:

- **S1, serial_link, the reference's design.** The netlist, die (496.8 um square), rows and tap cells of the reference flow after its pin placement (`3_2_place_iop` of the reference flow), with every pin removed. With the reference's pins kept, our placer gives 219.1 (the target of this work); the reference flow itself gives 201.2.
- **S2, serial_link, our floorplan.** The same netlist with our `floorplan.init` (utilisation 0.5, margin 5 um, no taps); the even spread gives 290.3.
- **S3, serial_link, the reference's first placement.** The cells as the reference's first placement without pins left them (`3_1_place_gp_skip_io`); only the pins are ours, so it compares the assignments alone.
- **I1, I2, I3, ibex.minimal**: I1 the reference's design (as S1), I2 our corpus netlist with our floorplan (as S2, even spread 414.9), I3 the reference's first placement (as S3).

### 1. HPWL after each stage

| Setup | Pins | First placement | Pins assigned | Second placement | Legalised | Detailed |
|---|---|---|---|---|---|---|
| S2 | even spread | | | 275.8 | 292.0 | 290.3 |
| S2 | assign | 144.8 (no pins) | 238.1 | 208.2 | 224.9 | 222.9 |
| S2 | assign, again after the second placement | 144.8 | 238.1 | 208.2 | 208.4 | **205.9** |
| S1 | the reference's | | | 194.7 | 223.9 | 219.1 |
| S1 | assign | 145.5 | 238.7 | 211.7 | 242.2 | 237.1 |
| S1 | assign, again after the second placement | 145.5 | 238.7 | 211.7 | 224.9 | **219.3** |
| S3 | the reference's | (reference) | 233.4 | 194.7 | 223.9 | 219.1 |
| S3 | assign | (reference) | 230.0 | 191.8 | 223.0 | 216.9 |
| I2 | even spread | | | 394.7 | 418.0 | 414.9 |
| I2 | assign | 298.4 | 379.8 | 364.2 | 387.9 | 384.5 |
| I2 | assign, again | 298.4 | 379.8 | 364.2 | 386.5 | 383.0 |
| I1 | the reference's | | | 353.3 | 392.9 | 386.5 |
| I1 | assign, again | 298.1 | 378.4 | 354.9 | 398.3 | 390.8 |

The pins assigned from our first placement cost 1.5 % less HPWL than the reference's on the reference's own first placement (S3: 230.0 against 233.4 after the assignment, 216.9 against 219.1 at the end), so the assignment is as good as the reference's. From our own first placement (S1) one assignment ends 8.2 % above the reference pins; a second assignment after the second placement closes it to 0.1 % (219.3 against 219.1). Against the even spread the flow saves 29 % on S2 (205.9 against 290.3) and 7.7 % on I2 (383.0 against 414.9).

### 2. Exact assignment against greedy projection

Final HPWL, one assignment (the second row of S1 and S2 above). "Nearest" gives each port in port order its cheapest free slot.

| Setup | assign | nearest | assign, again | nearest, again |
|---|---|---|---|---|
| S1 | 237.1 | 242.7 | 219.3 | 223.6 |
| S2 | 222.9 | 228.6 | 205.9 | 209.1 |
| S3 | 216.9 (pins 230.0) | 230.1 (pins 239.7) | 219.8 | 224.7 |
| I1 | 391.4 | | 390.8 | 389.9 |
| I2 | 384.5 | 378.1 | 383.0 | 375.4 |
| I3 | 386.8 (pins 445.3) | 382.2 (pins 443.4) | | |

The exact assignment wins on serial_link (743 pins on 1798 slots, many pins wanting the same edge), 2 to 6 %. On ibex.minimal (fewer pins per slot) the greedy one is 0.2 to 2 % shorter at the end, within the spread that the global placement adds (below).

**Section cost.** The reference sends a pin to the section with the lowest cost at its middle slot. With that rule (same flow, one assignment): S3 248.5 after the assignment and 239.0 at the end, S2 242.3, S1 254.2, I3 386.1, I1 392.6. With the cheapest slot of the section: S3 230.0 and 216.9, S2 222.9, S1 237.1, I3 386.8, I1 391.4. A pin whose best slot is near a section end otherwise goes to the wrong section and its neighbours with it. With the middle rule the result also depends strongly on the section size (S3 at the end: 20 slots 234.7, 50 slots 234.3, 100 slots 232.6, 200 slots 239.0, 400 slots 213.2, one section per edge 219.3). A second exact pass over windows that straddle the section boundaries changed the final HPWL by -1.3 % to +0.4 % and was left out.

### 3. Anchor

Final HPWL, one assignment.

| Setup | net | centroid | crossing | registers |
|---|---|---|---|---|
| S1 | 237.1 | 237.9 | 209.3 | 239.3 |
| S2 | 222.9 | 222.9 | 198.4 | 223.2 |
| S3 | 216.9 | 216.1 | 223.8 | 220.5 |
| I2 | 384.5 | 383.2 | 391.0 | 414.8 |

With the second assignment (by the net) after the second placement: crossing first gives S1 204.6, S2 192.4, S3 219.0, I1 393.4, I2 387.1; net first gives S1 219.3, S2 205.9, S3 219.8, I1 390.8, I2 383.0. The crossing anchor spreads the pins of serial_link around the boundary and shortens it by 7 % with the second assignment (11 % without), but lengthens ibex.minimal by about 1 % and loses on the reference's first placement (S3); the register anchor never wins (on I2 it pulls the pins away from the logic between port and register, +7.9 %). The net anchor, the reference's cost, stays the default; the others are settings for the designs they suit.

### 4. Cost of each constraint

S1 (our first placement) and S3 (the reference's), final HPWL, one assignment; the default rules are two tracks of spacing and a corner keep-out of 1 um.

| Rule | S1 | S3 |
|---|---|---|
| Default rules | 237.1 | 216.9 |
| Spacing of 1 track | 212.9 (-10.2 %) | 204.7 (-5.6 %) |
| No corner keep-out | 237.5 (+0.2 %) | 217.0 (+0.0 %) |
| Bus order: each of the 10 vector ports an ordered group | 265.7 (+12.1 %) | 242.7 (+11.9 %) |
| Side limit: the top and right edges excluded | 244.5 (+3.1 %) | 297.1 (+37.0 %) |

Track snap cannot be measured: the slots are the tracks, and a pin off a track is a check violation (`PIN0025`).

### 5. A second assignment after the second placement

Final HPWL; the limit is `max_move_um` of the second `floorplan.place_pins`.

| Setup | none | 20 um | 100 um | 1000 um | no limit |
|---|---|---|---|---|---|
| S1 | 237.1 | 234.8 | 227.9 | 219.3 | 219.3 |
| S2 | 222.9 | 221.1 | 212.9 | 205.9 | 205.9 |
| I2 | 384.5 | 382.8 | 381.4 | 383.0 | 383.0 |
| I1 | 391.4 | | | | 390.8 |
| S3 | 216.9 | | | | 219.8 |

The pins follow the cells of the second placement, which are much closer to their final places than those of the first; the larger the move, the larger the gain on serial_link, so the corpus flow runs the second assignment without a limit. A third global placement from the current positions changes nothing: the second one has met its overflow stop.

### 6. Port nets and internal nets

HPWL by the OpenROAD procedure (measured at commit `3a361bfbe9`, with a check command that has since been removed), split into the nets with a port (`getBTerms`) and the others.

| Placement | Total | Port nets | Internal nets |
|---|---|---|---|
| S1, the reference flow (no repair) | 201.2 | 20.9 | 180.3 |
| S1, our placer, the reference's pins | 219.1 | 33.5 | 185.6 |
| S1, assign | 237.1 | 44.8 | 192.3 |
| S1, assign, again | 219.3 | 27.2 | 192.1 |
| S1, crossing, then net | 204.6 | 15.3 | 189.3 |
| S2, even spread | 290.3 | 110.5 | 179.8 |
| S2, assign, again | 206.0 | 24.4 | 181.6 |
| I1, the reference flow (no repair) | 429.5 | 15.1 | 414.4 |
| I1, our placer, the reference's pins | 386.4 | 61.1 | 325.3 |
| I1, assign, again | 390.8 | 55.0 | 335.8 |
| I2, even spread | 414.7 | 88.7 | 326.1 |
| I2, assign, again | 382.9 | 72.2 | 310.7 |

On serial_link the port nets were 38 % of the HPWL with the even spread and are 12 % now; with our pins they are shorter than with the reference's, and the rest of the gap to the reference flow (219.3 against 201.2) is in the internal nets, the placer's part.

### First placement density

The reference runs its first placement at its place density (0.60 on sky130, `PLACE_DENSITY` of the platform), ours at `place.global.target_density` 1. A first placement at 0.6 (step knob), one assignment: S1 230.0, S2 220.1, I1 386.1 (against 237.1, 222.9, 391.4 at 1); at 0.7: S1 225.2, S2 212.0, I1 389.4. It helps a single assignment, is a setting of global placement, and the second assignment gains more; the corpus flow places at the target density of the kit.

### First placement: stop and start of the second

The first placement only gives the assignment rough places of the nets. Its settings are step knobs of `global_first` in the corpus flow data (`FIRST_PLACEMENT_KNOBS` and `SECOND_PLACEMENT_INIT` in `xtask-stack/src/pulp/pnr.rs`); the defaults of `place.global` do not change. Inputs: the netlists, floorplans and tap cells of `bench corpus pnr --kit sky130 --threads 8` (the checkpoint after `floorplan.tapcells`, kept), then the steps from `global_first` to `place.detailed`, one `siliconcraft run` each at 8 threads, as the corpus flow runs them. The knobs of the first placement: the overflow stop `place.global.overflow_stop` (default 0.1), the iteration cap `place.global.max_iters` (default 3000; at the cap the step warns `PLC0401`) and the bin cap `place.global.bins_max` (default 1024; the grid is the smallest power of two whose square holds the cells and fillers, so 64 is coarser than the default grid of every design here). The second placement starts at the centre (`init = "center"`) or at the cells of the first (`init = "current"`, the committed places; the fillers start at random either way).

Final HPWL after detailed placement (million DBU) and its geometric mean against today's flow (full first placement, second from the centre):

| First placement | Second from | serial_link.default | ibex.minimal | cv32e40p.default | cvfpu.fp32_fma | spi_host.default | Geometric mean |
|---|---|---|---|---|---|---|---|
| stop 0.1 (default) | center | 226.6 | 389.5 | 806.8 | 84.3 | 414.1 | +0.0 % |
| stop 0.1 (default) | current | 259.4 | 419.9 | 817.0 | 87.9 | 424.7 | +6.0 % |
| stop 0.3 | center | 227.5 | 393.6 | 806.3 | 84.0 | 413.7 | +0.2 % |
| stop 0.3 | current | 227.7 | 399.6 | 804.4 | 85.7 | 412.9 | +0.8 % |
| stop 0.5 | center | 225.4 | 391.0 | 800.1 | 86.3 | 412.4 | +0.2 % |
| **stop 0.5** | **current** | 224.9 | 397.5 | 802.1 | 86.5 | 415.3 | **+0.7 %** |
| 100 iterations | center | 235.8 | 400.4 | 801.5 | 83.9 | 411.9 | +1.0 % |
| 100 iterations | current | 232.3 | 400.5 | 798.2 | 84.4 | 420.2 | +1.2 % |
| 64 bins | center | 232.9 | 400.2 | 750.6 | 84.2 | 417.3 | -0.2 % |
| 64 bins | current | 229.2 | 410.1 | 788.4 | 84.1 | 411.0 | +0.6 % |

Iterations, overflow and CPU time of each placement, the cost of the first assignment (million DBU), and the wall and CPU time of the six steps from `global_first` to `place.detailed` (load average 4.5 to 6.0 of 28 cores; the HPWL is the same in every run, the times move with the load):

| Design | Setting | First: iterations, overflow, CPU s | Pins | Second: iterations, CPU s | Placement wall s | Placement CPU s | Final HPWL |
|---|---|---|---|---|---|---|---|
| serial_link.default | stop 0.1, center | 294, 0.10, 4.5 | 106.7 | 261, 4.1 | 3.0 | 12.9 | 226.6 |
| serial_link.default | stop 0.5, center | 141, 0.50, 2.2 | 120.0 | 261, 4.1 | 2.6 | 10.6 | 225.4 |
| serial_link.default | stop 0.5, current | 141, 0.50, 2.2 | 120.0 | 177, 2.8 | 2.2 | 8.5 | 224.9 |
| ibex.minimal | stop 0.1, center | 291, 0.10, 5.3 | 189.2 | 274, 5.0 | 3.4 | 13.4 | 389.5 |
| ibex.minimal | stop 0.5, center | 146, 0.50, 2.7 | 192.2 | 276, 5.1 | 2.9 | 10.9 | 391.0 |
| ibex.minimal | stop 0.5, current | 146, 0.50, 2.8 | 192.2 | 172, 3.2 | 2.4 | 8.6 | 397.5 |
| cv32e40p.default | stop 0.1, center | 309, 0.10, 15.8 | 126.9 | 300, 15.5 | 8.6 | 40.5 | 806.8 |
| cv32e40p.default | stop 0.5, center | 165, 0.50, 8.4 | 132.3 | 302, 15.5 | 6.8 | 33.1 | 800.1 |
| cv32e40p.default | stop 0.5, current | 165, 0.50, 8.5 | 132.3 | 178, 9.6 | 5.3 | 24.8 | 802.1 |
| cvfpu.fp32_fma | stop 0.1, center | 271, 0.10, 1.8 | 15.9 | 252, 1.7 | 1.4 | 4.4 | 84.3 |
| cvfpu.fp32_fma | stop 0.5, center | 126, 0.49, 0.9 | 16.7 | 255, 1.7 | 1.3 | 4.1 | 86.3 |
| cvfpu.fp32_fma | stop 0.5, current | 126, 0.49, 1.0 | 16.7 | 164, 1.1 | 1.0 | 3.1 | 86.5 |
| spi_host.default | stop 0.1, center | 323, 0.10, 6.8 | 35.2 | 318, 6.8 | 3.9 | 19.1 | 414.1 |
| spi_host.default | stop 0.5, center | 147, 0.50, 3.3 | 34.7 | 328, 6.9 | 3.6 | 16.5 | 412.4 |
| spi_host.default | stop 0.5, current | 147, 0.50, 3.3 | 34.7 | 173, 3.9 | 3.0 | 12.6 | 415.3 |

- A stop at 0.5 halves the first placement (126 to 165 iterations instead of 271 to 323, 49 % less CPU) and the pins it gives cost at most 13 % more (serial_link 120.0 against 106.7); the second assignment makes up for it, and the final HPWL is within the spread (geometric mean +0.2 %, -0.8 % to +2.4 %). A stop at 0.3 saves 31 % for the same result.
- A fixed iteration count stops the first placement at a high overflow (0.61 to 0.92 after 100 and 50 iterations), warns `PLC0401` and is worse on serial_link (+4.1 % at 100, +5.7 % at 50).
- Coarser bins save about as much (45 %) but move the final HPWL the most (serial_link +2.8 %, cv32e40p -7.0 %): the chaos of global placement, not a ranking.
- The second placement from the cells of the first converges faster: 164 to 178 iterations against 252 to 328 from the centre (38 % fewer), so the six placement steps take 35 % less CPU together (8.5, 8.6, 24.8, 3.1 and 12.6 s against 12.9, 13.4, 40.5, 4.4 and 19.1 s). It costs 0.5 % of HPWL on the mean against the centre start (+0.7 % against today, -0.8 % to +2.6 %; ibex.minimal is +1.5 % to +2.5 % at the stops 0.3 and 0.5 and with 64 bins), within the spread below.
- From a full first placement the second one from its cells stops at once (overflow already 0.1): the cells never react to the pins and the final HPWL is 6 % longer. The first placement has to stop early for this start.

The corpus flow takes the stop at 0.5 and the second placement from its cells.

### First placement of a design with macros

A mixed-size `place.global` has two descents around its macro legalisation [@eplacems15]: the first, of cells and macros, stops at `place.global.overflow_stop`, the second, of the cells with the macros fixed, at `place.global.cgp_overflow_stop` (default 0.07). The first placement of a variant with macros in the corpus flow sets both to 0.5 (`FIRST_PLACEMENT_MACRO_KNOBS`). Stopping only the first descent does not give a coarse placement: the second descent runs to 0.07, and the second `place.global` then starts below its own stop, has no descent of the macros and leaves them where the coarse placement put them, before the pins existed.

Measured with the test design `synthetic_mixed` of `sc-place` (seed 3, no pins assigned between the placements, so this shows the iterations and the end of the descents, not the gain from the pins): iterations of the first placement, of the second, and the HPWL after the second.

| Cells, macros | First stops | Second from | First: cells and macros, cells | Second: cells and macros, cells | HPWL |
| --- | --- | --- | --- | --- | --- |
| 5000, 20 | 0.1, 0.07 | center | 265, 15 | 265, 15 | 72653 |
| 5000, 20 | 0.5, 0.07 | current | 145, 127 | 0, 123 | 73162 |
| 5000, 20 | **0.5, 0.5** | **current** | 145, 0 | 148, 14 | 73761 |
| 20000, 40 | 0.1, 0.07 | center | 312, 15 | 312, 15 | 281539 |
| 20000, 40 | 0.5, 0.07 | current | 195, 122 | 0, 138 | 280402 |
| 20000, 40 | **0.5, 0.5** | **current** | 195, 0 | 159, 14 | 283055 |

Both stops at 0.5 run 44 % fewer iterations than the full flow on the larger design and 19 % fewer than one stop, for 0.5 % and 0.9 % more HPWL (45 %, 22 %, 1.5 % and 0.8 % on the smaller one; the 20 filler iterations of each placement are not counted). They are the only coarse first placement in which the second placement moves the macros. The test `a_coarse_first_placement_with_macros_needs_both_stops` holds the iteration behaviour. With many macros (200 cells and 60 macros, up to 2000 and 400) the macro legalisation after the early stop still ends without overlap. No corpus design with macros has been measured with these settings; a higher HPWL or a macro legalisation failure (`PLC0502`) on one would change them.

### Pins behind macros

cva6.default, sky130, the hand macro layout p2 (24 fixed SRAM macros in a left and a right column and a bottom and top row at the core edges, halo 2 um, core margin 5 um; the macros have obstructions on met1 to met4, the pins are on met3 left and right and met2 and met4 bottom and top), one netlist (225,350 cells, 845 ports), the corpus placement flow with both pin steps (`assign`, `net`, 200) from the Verilog netlist to the placed DEF, then `route.global` (tile 6.9 um, met1 to met5), 8 threads. The two builds differ only in the slots behind macros.

| Slots behind macros | Pins behind a macro (bottom, right, left) | Global route overflow um | Left 50 um band um | Box x 0 to 1,400, y 1,400 to 3,200 um | Demand m |
| --- | --- | --- | --- | --- | --- |
| taken (the old rule) | 577 (312, 45, 220) | 150,498 | 23,519 | 75,184 | 21.558 |
| removed | 0 | 133,961 | 13,255 | 59,593 | 21.756 |

`PIN0074` reports 12,748 slots behind macros (bottom 6,880, right 2,934, left 2,934; the top row leaves 3.4 um, more than a row, so the top edge stays open). The pins move to the top edge (224 to 409) and to the gaps between the macros of the side columns; the overflow at the left die edge falls by 44 %, the total by 11 %. The mouth of the left middle channel (x 1,000 to 1,200, y 2,000 to 2,200 um) still holds 25,803 um.

A region rule with `assign`: the hand layout p3hw of cva6.default puts every port on the top edge from x 1,877 to 2,677 um (met2 or met4, the rest of the boundary excluded). With the room of a section counted as all its slots, `assign` failed with `PIN0038` (the sections at the ends of the window held slots outside it). With the matching, both pin steps of the flow place all 845 pins in the window (x 1,877.0 to 2,676.5 um).

### Spread

The global placement is a chaotic function of the pins: small changes of the pins move the final HPWL by several percent (S2 from 212.0 to 222.9 over first-placement densities from 0.6 to 1). Differences below about 3 % on one design are not a ranking.

### Threads, time and memory

The whole flow at 1 and 28 threads, back to back (load average 15 to 23 of 28 cores), writes byte-identical DEFs (S1 and I2, with and without the pin steps). Wall time, CPU time and peak resident set of the flow:

| Flow | 1 thread | 28 threads |
|---|---|---|
| S1, the reference's pins (no pin step, as main) | 5.2 s, 4.9 s CPU, 91 MiB | 1.5 s, 15.2 s CPU, 95 MiB |
| S1, assign, again | 8.1 s, 8.0 s CPU, 92 MiB | 2.4 s, 27.3 s CPU, 100 MiB |
| I2, even spread (as main) | 5.8 s, 5.7 s CPU, 84 MiB | 1.9 s, 17.1 s CPU, 87 MiB |
| I2, assign, again | 10.6 s, 10.4 s CPU, 85 MiB | 3.1 s, 32.3 s CPU, 91 MiB |

The pin step itself takes 16 to 40 ms; the extra time is the second global placement.

## Evidence

- Tests in `sc-pins` (`assign/tests.rs`, `slots/tests.rs`) on a 100 by 100 die: the cost by hand; the nearest slot for one port with both methods; the exact assignment beats the greedy one by the hand sums (2 x 6 against 2 x 14); the section counts per edge; a full section sends the next port to the next best; the section of the cheapest slot (fails with the middle-slot rule); every port in its own slot and a clean check; an ordered group in list order and strict along an edge with two layers at each position; an unordered group by its anchors; a group never straddles a fixed pin; a mirrored pair across the boundary, and the partner of a fixed pin across from it; an edge interval and a layer rule against the cost; a move limit; `PIN0004` and `PIN0038` with their messages; the same pins at 1, 2, 4 and 8 threads; `SlotGrid::mirror` on every slot.
- Tests in `sc-app` (`floorplan/place_pins/tests.rs`) on the flat sky130 netlist with hand-placed cells: pins next to their cells with both methods and a clean `floorplan.pin_check`; the three `PIN0037` notes; fixed pins kept and the others replaced; a move limit of 0 keeps the pins; the register anchor follows the register, and `PIN0041` for the port that reaches none; the mean pulls the pin to the far cells and the box does not; `PIN0040` for an unconnected port; `PIN0039` for each bad value without a change of the epoch; the same pins at 1 and 4 threads; the crossing point by hand; the contract.
- Mutations checked, each fails a test: the fixed pin between a group's ends ignored, the move limit ignored, the Hungarian result replaced by the identity, the mirror of a slot replaced by itself, two layers at one position in a group run, the anchor order of unordered groups replaced by the list order, a section taken without room, the nearest search without the rule test, the top-edge mirror index, fixed pins treated as placed, the register walk reversed or without its stop at registers, the move limit dropped in the step, the net anchor replaced by the mean, the crossing taken on the far side.
- Tests in `sc-pins` (`cover.rs`) on hand boxes: a block at the core edge closes the die edge on its layers only, the open ends of its span, the gap of one site on each side, and the rule without rows. In `assign/tests.rs`: a section counts only the slots of a region as room, and a port with a region moves a port without a rule to another section.
- Tests in `sc-app` (`tests/it/place_pins_macros.rs`) on a generated sky130 design with a block against the left and one against the bottom core edge: no pin behind the left block with `assign` and `nearest`, the inputs of the bottom block on met4 under it (a layer it does not occupy), `PIN0074`, `PIN0075` with the epoch kept, the same pins at 1 and 8 threads, and `assign` with every port in a top-edge region that holds a few more slots than ports and sections of 40 slots.
- Mutations checked, each fails a test: no slot behind a macro, every layer closed, the rule test left out of the augmenting path (the old room count).
- `bench corpus pnr` on the sky130 variants up to 20 k cells: see the corpus table below.

## Corpus

`bench corpus pnr --kit sky130 --max-size 20k` with the pin steps and the first placement stopped at 0.5 (`hpwl_dbu`, the HPWL of `place.detailed`, million DBU): cv32e40p.default 802.1, cvfpu.fp32_fma 86.5, ibex.minimal 397.5, serial_link.default 224.9, spi_host.default 415.3, all legal. Against the even spread on the same netlists (the `netlist.v` that the sweep keeps, read again, so the HPWL is not that of the sweep to the last digit; the same floorplan, tap cells and steps otherwise, with the first placement to the default stop and the second from the centre):

| Variant | Even spread | One assignment | Two assignments | Change |
|---|---|---|---|---|
| cv32e40p.default | 860.3 | 760.9 | 757.0 | -12.0 % |
| cvfpu.fp32_fma | 96.5 | 83.9 | 83.8 | -13.2 % |
| ibex.minimal | 449.8 | 412.9 | 404.9 | -10.0 % |
| serial_link.default | 312.8 | 232.3 | 225.5 | -27.9 % |
| spi_host.default | 444.9 | 417.1 | 416.6 | -6.4 % |

## Revisit when

- Pins in front of a channel between macros take the loads into the channel: a cost or a capacity for the slots in front of a channel would then join the removal.
- Pins move inside global placement: the second assignment may then be unnecessary.
- A timing cost (net criticality, port delays of the constraints) enters the slot cost.
- A design with many pins per slot shows the greedy section step as the limit: an exact transportation of ports to sections would replace it.
- The crossing anchor wins on more corpus designs than the net anchor.
- The second placement from the cells of the first costs more than the spread on a larger corpus (above 3 % on the geometric mean): start it from the centre again, with the first placement still stopped at 0.5.
