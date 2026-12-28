---
title: Antenna repair
description: route.antenna, jumper insertion by tree cutting, route.diodes, diode insertion, route.repair_antennas, the rounds of the repair, the adaptation to ratio rules, the parallel structure and the measurements.
---

## Decision

`route.antenna` (module `antenna` of `sc-route`, command in `sc-app`) repairs the antenna violations that `route.antenna_check` finds with jumpers: a short piece of a wire near the gate is replaced by two vias and a wire on the routing layer above, so the partial net of the gate holds less metal while its layer is etched. No cell moves and no net is rerouted. Only nets with a violation change. The gates it leaves go to `route.diodes` (section Diodes), and the rounds of the three repair commands are one step, `route.repair_antennas` (section Rounds).

The position of a hop follows the tree-cutting method of Su, Chang and Hu [@su07-obstacles]: bottom up, a cut is put as far from the gate as its limit allows, because the farther the cut, the more metal lies behind it and the more gates it relieves. The paper bounds a length (or area, or perimeter) per gate on a tree. Our limits are ratios of the library, so the position is searched with the ratio model of `sc_drc::antenna` itself and not with a length bound of our own.

## Method

For each net with a violation, bottom layer first, each violating row (gate, layer, oxide model) in row order:

1. The partial net of the gate on the layer is found by Dijkstra over the touching shapes of the layers up to it, from the pins of the gate. Its wires on the layer that a hop can replace are the candidates: regular routed paths along an axis, long enough for a hop. A wire is cut beyond the place where the partial net comes to it (the pads, cuts and pin metal it touches, reached before the wire), to either side, so a gate whose via sits in the middle of a wire has a candidate on each side. Candidates are ordered by distance from the gate.
2. A binary search over the candidates finds the farthest one whose nearest cut makes the gate legal, then a binary search along that wire (on the manufacturing grid) the farthest position. Every probe is one `check_net` on the net with the hop in it. A probe is good when every ratio of the row of the gate is at most 98 percent of its limit (the margin `LIMIT_MARGIN`) and no violation exists that was not there before. The margin is there because the reference checker and ours differ in the ratio of some gates by up to 1.7 percent over ratios of 100 or more, so a gate left exactly at its limit is a violation for one of them (two such gates were the only disagreement on the violation sets of the first repaired layout). When no single cut fixes the gate (two tails of one wire, a branch beside the gate), the cut that lowers the row the most among the nearest candidates is made, as the paper removes the heaviest branch first, and the loop of the net goes on with the next row. The candidates are taken by how far each cut lowers the row, and on each one the positions are tried from the nearest one along the wire in steps of the shortest hop length, at most 16 steps and 6 positions that held a legal cut. One candidate therefore takes at most 17 of the 256 visits and 6 of the 24 engine checks of the gate, and the next candidates are still tried.
3. From that position towards the gate (then on the candidates nearer the gate) the positions are tested, at most 256 visited and 24 of them with an engine. A position whose shapes meet or come closer than the plain spacing to metal of another owner is refused at once, from the store, without an engine. A cut is refused when it leaves the net in more connected parts than before (wires, via shapes and pin shapes joined as the antenna check joins them). Otherwise a local engine of the store around the hop, with the hops already made in this plan, is checked before and after the edit, and a position is legal when no rule has more violations by layer, rule and owners after than before (a hop changes the rectangle of a violation that was there before, so the rectangle is not the key). Each position is tried with three hop lengths. The first legal one is made.
4. A hop is two vias of the library (the `DEFAULT` via of the layer pair, else the first) a hop length apart on the centre line of the wire, the wire on the layer above between them, and the two parts of the old wire on each side. The length is two pad half extents plus the spacing of the layer, or the spacing of the two cuts of the hop when that is longer, rounded up to the manufacturing grid; the longer lengths are one and a half and two times that. The two cuts belong to one net, so the cut spacing is the one that `Tech::cut_spacing` gives for cuts of one net (an edge to edge rule adds the extent of the cuts along the wire, a centre to centre rule does not). On a layer with cut class tables the length grows by grid steps until `cut_pair_violates` is false for every pair of a cut of the first via and a cut of the second (a via of several cuts is asked cut by cut, never as one box), starting at the length of the pads and the spacing, from which the cuts are apart and the test only gets easier with distance. On alternating layers the hop wire runs against the preferred direction of the layer above. The rule of wires on tracks does not check such a wire, but a layer that takes rectangles only or has rules for wires against its direction, which the checker does not check, takes no hop of that kind (`wrong_way`). A hop end that lies on a via of the net with the same cut (the net has it, or an earlier hop of the plan made it) uses that via and adds none, because two equal via records of one net are shorts of the cut to the reference checker; a hop end whose cut touches another cut of the net in part, or a cut of one of its pins at all, would merge the two cuts and is no place for a via (the position is refused, as one that breaks a rule is).

A gate that keeps a violation is reported with one reason: the layer is the top routing layer (`no_higher_layer`), the library has no via to the layer above (`no_via`), the partial net has no wire that a hop can replace (`no_wire`), it is over its limit even with its nearest wire cut off (`over_limit`), a hop would put a violation on the layer above or on another gate (`hop_violates`), every position tried breaks a rule (`no_legal_place`), the hop would be a wire against the direction of a layer that takes none (`wrong_way`), or the violation is on a cut layer, which a hop does not reduce (`cut_layer`). A cumulative violation that no hop on its own layer fixes is tried on the routing layers below, nearest first, because the cumulative ratio adds the pieces of the layers below. A gate that a later hop of the plan fixed is not reported. The loop of a net is bounded by twice its violating rows plus eight.

## Where the model differs from the paper

| Paper | Here |
| --- | --- |
| One bound per gate on a length, area or perimeter of the tree edges | Ratios of area or side area over gate area, one limit per layer and oxide model from the library; the model is the check itself |
| One gate per bound | Gates in one piece share it: the piece has the sum of their gate areas, so one hop relieves them all (`gates_in_one_piece_share_it_and_one_hop_relieves_them_all`) |
| A gate is safe when it is beside a diffusion | The limit depends on the diffusion area in the piece. A cut that takes the driver away from the gate gives the gate piece the plain limit, which the search sees because every probe is a full check (`the_diffusion_of_the_driver_in_the_piece_is_counted_with_and_without_the_cut`) |
| No cumulative bound | Cumulative ratios (used by some kits) add the pieces of the layers below, so a violation on a layer can be fixed by a hop on a lower layer (`a_cumulative_violation_is_fixed_on_the_layer_below_that_holds_the_area`) |
| A tree | Routes may hold loops. The distance order is a shortest path, and a cut that does not separate the gate from the metal behind it does not lower the ratio, so the probe rejects it |
| Obstacles are forbidden regions on the layers above | The design rules of the whole design decide, by the local engine, including minimum area, spacing, via enclosure and end of line |
| Jumpers go to the top layer | One hop goes to the layer above the violating one, and the ratio on that layer is part of every probe, so the hop never creates a violation there |
| Minimum number of jumpers (optimal) | Optimal for one gate on a path when the ratio is monotone along it; the search is a heuristic otherwise (several gates, loops, diffusion), and one hop is made at a time with the net checked again after each |

The Su and Chang paper of October 2007 (the linear-time version without obstacles) could not be read in full; the design follows the April 2007 paper, which contains the same tree-cutting problem with obstacles.

## Parallel structure

```mermaid
flowchart LR
  check["Check: rows with a violation"] --> nets["Nets with a violation"]
  nets --> plan["Plan of each net, in parallel, against the store"]
  store["Store of every shape"] --> plan
  plan --> take["Take plans in net order: footprint free?"]
  take -->|taken| edit["Edit the store"]
  take -->|clash| wait["Plan again next round"]
  wait --> plan
  edit --> commit["One transaction"]
```

- The gather and the check run once, and the store is built once over every shape, as for `route.check`. Everything after that costs in proportion to the nets with a violation: the wires and vias of those nets only are listed (`DesignSource`), one task per net cut by cost (`try_map_costed`, shapes of the net plus the pins).
- A plan is a function of the net and the store. Planning reads the store and edits nothing. Taking is serial and in net order and costs the hops of the plans: a plan is taken when its footprint (its shapes grown by one halo of the store) meets no footprint taken in the round, and then the store is edited with its shapes (`Store::edit_rects`, sized by the polygons it touches). A plan that clashes waits for the next round and is planned again against the edited store. The first plan with a hop of a round is always taken, so every round takes one at least and the rounds end. Two nets therefore never take the same space, and the result is the same at any thread count (`the_repair_is_the_same_at_one_two_and_eight_threads`).
- Serial parts: the taking and the store edit (edit-sized), the commit (one transaction, sized by the hops) and the sort of the left list. None grows with the design.
- Memory beyond the store: per running task one net (its wires, vias and pins), the elements and adjacency lists of its search, and one local engine of a window around a hop. The bound is threads times the largest net and window.

## Hops against other wiring

A hop is legal when it adds no rule violation. Many gates have no legal hop: the pad of the via to the layer above is too close to a wire of another net on the next track, or a signal wire of another net runs over the place of the hop on that layer. Such a gate would take diodes, which load the net and cost setup slack. When no legal hop is left for a gate, the second search of the plan (`Conflicts::Wiring`, always on in `route.repair_antennas`; `route.antenna` alone makes legal hops only, because it has no router to clear the rest) allows a hop that breaks a rule against the routed wiring of other nets, and the ECO route moves that wiring away.

The rule of the second search:

- Only the routed wiring of other nets may be in the way. Supply wiring, pins, obstructions, blockages and the shapes of a hop made earlier in the same run are never in the way (`blocked`, checked from the store within the largest spacing of the layer). A rule violation of the net with itself is never allowed: the local engine counts the violations by layer, rule and owners, and a hop is accepted when each count that rose has another net among its owners.
- The first search (no conflict) runs first and is unchanged, so a gate that has a legal hop gets the same hop as before. The second search runs only when the first ends with `no_legal_place`, with its own bounds on the sites and tries.
- A net that has a hold released (below) takes no hop of the second search in the rounds after.

Every hop of the run is held metal: the hop wire on the layer above (with the pieces a later hop left of it), the vias it added and their shapes, per net (`HeldHops`, returned by the plan with the nets in net order; `route.repair_antennas` hands them to `route.eco`, which takes them as an argument; nothing is stored in the design or in a global). The ECO keeps held metal as follows (`sc_route::detailed::held`):

- A clip that rips the metal of a net leaves the held wires and vias of the net, and their ends in the clip join what is lost. The loop removal never cuts held metal, and a cut that would leave a piece of it with no way to a pin is not made (the loop is kept and counted).
- Other nets see the held shapes as the fixed shapes of their net: the repair never rips it for them, they route around it, and a violation between held metal and a neighbour moves the neighbour.
- A net that is routed again from nothing (row 0, and the later rows that start the changed nets again) starts with its held metal.
- At the end every held hop is checked: all of it is in the route, and the lower end of each of its vias has metal of the net on the lower layer (a wire that holds the point, another via there, or a pin). A net that fails is reported (`held_open` in the output of `route.eco`).

Rule of the release. After an ECO run the nets whose held metal is not whole or has an end with nothing below it, and the nets with a rule violation that touches their held shapes, are released: their hops are no longer held, and the ECO runs again, at most twice more in a round (`RELEASE_PASSES`). Without the hold the router can remove the hop or move it as any other metal, and a violation on it is repaired as any other. The released nets take no conflicting hop in the rounds after, so their gates that the hop no longer serves go to the diodes. The bound is two releases per round and the nets of a release only shrink, so the loop ends; a round whose ECO ends with more rule violations than it started with is taken back (`rejected`), so no hop leaves a rule violation behind in a design that is kept. The count of released nets is `holds_released` in the output of each round.

The minimum area violations of held hops come from a hop that the reroute left as a spur. A layout of `ibex.full` after an ECO that held its hops and did not check them had two minimum area violations on `met3` that no later run removed, and the next round on it was taken back with 8. Each violation is the box of the `met3` pad of a `via3` at one end of a hop (0.38 by 0.32 um, 0.12 um2 against the 0.24 of the layer) with no `met3` wire of the net touching it. Before the ECO a `met3` wire ran from that end to a branch to a sink pin; after it the branch was gone and the pin was joined to the other end of the hop. The clip that ripped the branch counts the hop as kept metal, so the end of the hop and the other end are one part and a new route to either one joins the pin. The router took the nearer end, and the first end was left with its pad alone: a spur of held metal. Held metal is never ripped and no route joins to an end that is already part of the net, so nothing enlarged the pad or took it away. The ECO now ends with a check of every held hop (all of it in the route, and metal of the net below each end of each via), the loop removal refuses a cut that leaves a hop that way, and a net that fails the check or has a rule violation on its held metal is released. Without the hold the hop is ordinary metal of the net: the repair of the rule violation rips it and routes the net without the spur.

Cost. The nets with held metal are the nets with a hop, and the work for them is that of the hops (a binary search per net in the clips and the marks, one pass over the held nets at the end). A net without held metal costs one failed search. The result is the same at any thread count: the plans read the store and the shapes of the hops taken before the round, and the held set of the ECO is sorted by net.

## Evidence and what would change it

The hand-made nets of `crates/sc-route/tests/it/antenna.rs` assert exact positions, layers and reasons: one gate, gates in one piece, gates far apart, the driver diffusion, a blocked best position, a position nothing serves, the top layer, a hop that would break the layer above, a hop that would leave a branch open, a hop against the direction of a layer that takes none, a gate in the middle of a wire, a cumulative limit, a band of close nets that clash in a round, and the equality at one, two and eight threads.

The hops against other wiring are held to `tests/it/antenna.rs` (the second search makes the hop and returns its metal, a legal hop is not forced, a pin, supply wiring or an obstruction is never in the way, a net in the avoid list takes no such hop, the result is the same at one, two and eight threads), `tests/it/held.rs` (a held hop stays while the neighbour over it is moved and the net is ripped for another short, and without the hold the same input loses the hop; a net routed from nothing at the start keeps its hop; a hold the result does not keep whole is reported; a hop end with no metal below it is joined by the window of an open pin and breaks no minimum area; a lone hop pad is reported and, released, repaired; one, two and eight threads), `tests/it/loops.rs` (the loop removal never cuts a held hop and does not make a cut that leaves one with no way to the pins) and the unit tests of `held.rs` (the check of the ends).

The measurements on routed layouts of a large design are below. The `cvfpu.full` numbers were measured with the earlier search (hop length from the pads only, a partial hop at its nearest position only) and are not re-measured; the `ibex.full` numbers after them are current.

Inputs: two saved routed layouts of the largest corpus design, sky130 (`cvfpu.full`, 157850 nets with two terminals or more, no re-route), the first written by an early flow (278786 rule violations, mostly shorts) and the second by the engine gate run (`nthu`, 20 rule violations). Library: the sky130 hd library of the corpus kit. Debug-optimised build, 8 threads, a box with a load average of 70 to 440 (the run times are an order of magnitude only).

| Layout | Violations before | after | met1 | met2 | met3 | met4 | met5 | via4 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| second (20 rule violations) | 6105 | 3255 | 41 to 1 | 505 to 56 | 2639 to 536 | 2346 to 2091 | 563 to 563 | 11 to 8 |
| first (278786 rule violations) | 4498 | 3166 | 17 to 8 | 241 to 64 | 1813 to 774 | 2200 to 2093 | 224 to 224 | 3 to 3 |

Both counts are those of `route.antenna_check` (6094 and 4495 of them partial side area, the rest partial cut area). The gates left, by reason, on the second layout: 2657 `no_legal_place` (2069 on met4, 532 on met3, 55 on met2, 1 on met1), 563 `no_higher_layer` (all met5), 25 `hop_violates`, 8 `cut_layer` and 2 `over_limit`; on the first: 2927 `no_legal_place` (2084 on met4, 771 on met3, 64 on met2, 8 on met1), 224 `no_higher_layer`, 11 `hop_violates`, 3 `cut_layer` and 1 `over_limit` (the counts per reason are those of `left_out`).

| Layout | Nets with a violation | Nets repaired | Hops | Vias added | Wire moved up (um) | Rule violations before and after | Open nets before and after |
| --- | --- | --- | --- | --- | --- | --- | --- |
| second | 2715 | 1625 | 2178 | 4356 | 1754 | 20 and 20 (the same list) | 0 and 0 |
| first | 2365 | 976 | 1124 | 2248 | 888 | 278786 and 278774 (see below) | not measured and 0 |

The wire of a net is as long as before: a hop replaces the stretch it spans, so the moved length is wire taken from the layer of the violation and put on the layer above. On the first layout 16 violations of the rule check are gone (a hop took the wire out of an overlap) and four net pairs that already short on met3 report one rectangle more, because a cut splits the rectangle of a short into two; the pairs were shorted before. The count of rules by layer, rule and owners that decides a hop is not the count by rectangle, so a violation whose rectangle changes is not a new one. Opens are read by an independent connectivity check of the reference flow on the written DEF (every net with two terminals or more, pins and shapes): 0 open before and after on the second layout.

Run time and memory, second layout, the repair step alone (gather and check 3 s, store build 2 s, planning and taking the rest, commit 0.02 s): 184 s wall and 1074 s CPU at 8 threads (parallel efficiency 0.73, 6 rounds of planning) and 1535 s wall and 1214 s CPU at 1 thread (the load average was 375 then, so only the CPU time compares). The written DEFs at 1 and 8 threads and the lists of the gates left are byte-identical. The whole process, which reads the 357 MB DEF and runs both checks, peaks at 4302 MiB at 8 threads (load, two antenna checks, two rule checks, the repair, the write) and at 3505 MiB at 1 thread (load, repair, write only). The peak of reading the design alone was not measured. First layout, 8 threads: 324 s wall and 1971 s CPU for the repair step, 4672 MiB for the process.

Most of the work is the local engines of the rule check. The first measurements spent about half of the CPU time in building polygons of the store for each position tried: a polygon of a supply grid or a clock net is large, and a window that holds it whole costs the net. The engine of a position is now built from the shapes that meet the window, so a polygon is what the window makes of it; both counts of the check (before and after the edit) see the same cut, and only a rule with more violations after counts. On `ibex.minimal` (116 nets with a violation) the window engine, the shared engine of the hop lengths of one position and the test of the position against the metal of other nets before an engine is built took the CPU time from 84 s to 48 s with the same result.

On `ibex.minimal` with the same method, 162 violations fall to 33 (25 `no_legal_place` and 8 `no_higher_layer`), and the rule check stays clean. The positions refused there are refused on met5: in a debug run of an earlier build, 4450 of the refused positions broke met5 spacing and 4375 shorted another net on met5 (of 4913 refusals), so the layer above is full near the met4 gates that stay.

The bounds of the position search are not what leaves these gates. On the second layout, 400 positions with an engine and 8192 visited (in place of 24 and 256) leave 3138 violations in place of 3255 (met4 1996 in place of 2091) for 1713 s of CPU, load and check included. After the repair 3177 gates on 1506 nets keep a violation; the median is 1.66 times its limit and 38 gates are above 6.9 times.

The reference checker comparison (`cargo xtask bench antenna-compare`, `check_antennas -verbose` of the reference flow on the same DEF and LEF files) on the repaired second layout: 7117660 entries matched, none only ours and none only theirs, and the violations are the same set (3255 in both, none on one side only). The bench still ends with its verdict "disagree", because 1502 ratios differ beyond the printed digit (the worst by 2.03 absolute, 1.7 percent over ratios of 100 or more); the unrepaired layout has the same 1502 (7113790 entries, 6105 violations in both), so they are differences of the two checkers on this design (see the differences on the page of the check; their cause here is not investigated) and not an effect of the hops. The first run of the repair, which accepted a ratio exactly at the limit, left two gates that the reference counts as violations; the margin of 2 percent removed them.

The hop length and the positions of a partial hop were measured on a routed `ibex.full` (sky130). The layout was routed by `route.global` (tile 6.9 um, no reserve) and `route.detailed` (95108 violations to 0) from the placed `ibex.full` of a global routing engine comparison, and written as DEF. Library: sky130 hd of the corpus kit; release build, 8 threads, `route.antenna` alone on the saved DEF. The jumper step takes 5051 violations to 1290 with 2557 of 3169 nets with a violation repaired, 3537 hops and 7049 vias. The gates left, by reason: 1239 `no_legal_place`, 34 `no_higher_layer`, 14 `hop_violates` and 3 `cut_layer`. The written DEF read back gives 0 violations in `route.check -scope routed`. The script with the read of the layout, the check and the write of the DEF took 85 s wall and 529 s CPU on a box with a load average of 40 to 60 (an order of magnitude only).

What would change the choices: a measured case where the search misses a position that exists (the monotone assumption of the binary search fails on loops or on several gates) would move to a scan of the positions; a repair that leaves many gates with `no_legal_place` on wiring that has room on the layer above would add hops that move a neighbouring wire; diodes are the way for the gates with `no_higher_layer`.

## Diodes

`route.diodes` (module `diodes` of `sc-route`, command in `sc-app`) puts an antenna diode at the gates that the jumpers leave over their limit (mostly the top routing layer, which has no layer above, and gates whose neighbouring wiring takes every hop). A diode adds its diffusion area to the partial net it joins, and the limit of every ratio of the library rises with the diffusion area of the partial net. No wire is changed: the command adds instances, their connections and places, and names the nets it changed; `route.eco` routes them. The wiring of the nets named in `nets_of_moved` also no longer fits the cells that moved.

### Method

1. Rows over the limit come from `sc_drc::antenna` (the same check as `route.antenna_check`); there is no second ratio model.
2. The diode cell is the cell of class `CORE ANTENNACELL` of the library with an input pin that has `ANTENNADIFFAREA` above zero and no gate area; the check counts the diffusion of that pin in every partial net that holds it. No such cell, several without `cell`, or a cell without diffusion area are errors (`RTE0064` to `RTE0066`). No cell name is in the code.
3. Per net, in parallel, the plan adds one diode at a time to the worst gate and checks the net again with the diffusion of the diodes added to the pin of that gate (from the layer of the diode up). A round gives one diode to each partial net at most: gates whose rows have the same partial ratio share a diode, because the diffusion of a piece is the sum over its pins. A diode joins the net at the lowest layer where its gate is over its limit, so its diffusion counts on that layer and every layer above, and a gate with a violation on a high layer and one on a lower layer gets one diode for both (`a_diode_joins_at_the_lowest_layer_of_the_gate_that_is_over_its_limit_and_serves_the_higher_rows`). The plan ends when every row that was over its limit is at most 98 percent of it (`LIMIT_MARGIN` of the jumper repair, one constant). A diode that lowers none of the rows of its gate that were over the limit is taken back and the gate is left (`no_effect`); a diode that lowers one row and not another stays, and the row it cannot lower is left (`a_diode_that_lowers_one_row_of_a_gate_stays_and_the_row_it_cannot_lower_is_left`). A gate at its bound of 32 diodes, or a net at 256, is left as `too_many` (`a_gate_that_needs_more_than_the_bound_of_diodes_is_left_as_too_many`; the diodes added up to the bound stay in the plan). The plans are the same at any thread count (`the_plans_are_the_same_at_one_two_and_eight_threads`).
4. The diode must join its net on the layer of the violation or below. The plan puts its diffusion in the partial nets from that layer up, so the wiring that connects it must stay at or below that layer. `route.eco` keeps the metal of the net and joins the pin of the diode inside a window of the net (see [detailed routing](/design/routing/detailed-routing/), ECO routing); it is not told the layer, the search takes the cheapest place of the metal of the window, and the antenna check after the round decides.
5. The places are taken serially in net order, one diode at a time. `FreeSites` of `sc-place` is built with every cell as an obstacle, so it gives the free row space. The nearest free site to the pad of the gate is taken as it is when the Manhattan distance of the centre of the diode is within `reach_um`; no cell moves. Otherwise the diode goes to the nearest row site with the cells ignored, and one window legalisation (`Scope::Window` of `place.legalize`, Abacus in a window around the diodes, with the diodes already on a free site and the cells of a clock tree held) moves the cells around it. The result is checked as `place.legalize` checks it (`RTE0071` if not legal and nothing changes). A gate with no row space for its diode is left (`no_place`).
6. Filler cells (class `CORE SPACER`, no connected pin) are fixed and take every free site. The parameter `fillers` has no default: `refuse` stops with `RTE0067`, `remove` deletes them in the transaction of the diodes, and `finish.fillers` fills the free sites again. The routed layouts of the corpus are written after the fillers, so they need `remove`; nothing else of the placement changes by it.
7. The plan, the places and the `require` check come before the commit; the transaction holds the deletion of the fillers, the new instances and the moves, and it is dropped on every error, so a failed step changes nothing (`require = clean` with gates left, `RTE0071`, a cancel). The file of `left_out` is written after the commit, or before the error of `require = clean`, which leaves the design as it was.

Cost: the gather, the check and the model build are one pass over the design (as for `route.antenna`); the plans cost the violating nets; the places cost the diodes; a second model build and a window legalisation run only when a diode needs neighbours to move. The serial parts are the places (diode-sized) and the legalisation (windows around diodes). Memory beyond the design: per running task one net with the modified pin data of the gates that got a diode.

### What is followed and what differs

| Source | Here |
| --- | --- |
| The reference [@openroad-grt-antenna-code] takes the number of diodes per gate from its antenna checker and inserts that many at each gate listed | The count is found with the ratio check of the repair, with the diffusion added, per partial net: the fewest diodes that bring every violating gate under the limit with the margin, shared by the gates of one piece |
| It places the diode beside the gate on the side the layer direction gives, by an alternating scan of at most 50 offsets against fixed cells and diodes placed before; with no legal offset the last one stays and the detailed placer legalises | The free site nearest to the gate by `FreeSites::nearest`; when it is beyond `reach_um`, the cells around the diode move by a window legalisation that is checked, and no diode stays illegal |
| Cells are not moved to make room | Cells move only where there is no free site within reach, and the output names the cells moved and the nets they touch |
| Jiang and Chang [@jiang06-diode-jumper] fix antenna violations by diode and jumper insertion together, at minimum cost, in polynomial time, by a minimum-cost network flow | Jumpers come first (`route.antenna`, tree cutting) and diodes only for what remains, so the two are not optimised together and no flow is solved. Only the abstract and the introduction of the paper were read here; the flow formulation is not used |

The result is a heuristic for the count: the round adds a diode to the worst gate of each piece, which is the minimum when the gates of a piece are alike and may add one more when they are not.

### Kit data

The cell LEF of the sky130 high density library that the corpus kit reads has no `ANTENNADIFFAREA` on the pin of its diode (`sky130_fd_sc_hd__diode_2`, class `CORE ANTENNACELL`). Without it the antenna check cannot count the diode, and `route.diodes` stops with `RTE0066`. The SPICE model of the kit gives the junction area of that cell as 0.4347 square microns; that is the value of the pin where a LEF carries it.

### What would change it

A measured case where the count is above the least that the ratio check allows, or where the neighbours that move cost more nets than a longer reach, would move the choice of the place to a joint choice over the diodes of a region. A kit whose rules make the diode join the net on a layer other than the violating one would add that layer to the plan.

## Rounds

`route.repair_antennas` (module `antenna_rounds` of `sc-app`) is the step that runs the repair to its end. It calls `route.antenna`, `route.diodes` and `route.eco` in that order, the same commands that run alone (the way `synthesize` calls its stage commands), so no engine has a second copy. The ECO is needed because a diode adds a pin that the wiring does not reach and a legalisation may move cells; rerouting the nets can in turn make a new antenna violation, so each round starts from a new check. The ECO runs again, up to three times in all, when it leaves a net open or more rule violations than the round started with (it finds the nets still changed and routes them from nothing in a new run). A round that has no hop and no diode does not run the ECO, and a round whose hops are all legal and that has no diode does not either (a hop is checked against the design rules when it is made). A round with a hop against other wiring runs it (section Hops against other wiring).

The rounds end at the first of these, and the stop is in the output:

| Stop | When | Design at the end |
| --- | --- | --- |
| `clean` | the check finds no violation | after the last round |
| `no_fix` | a round has no hop and no diode: the gates left cannot be fixed | after the last round kept |
| `stalled` | a round did not lower the number of violations | the round is taken back |
| `rejected` | a round left more rule violations than there were, or a net open | the round is taken back |
| `rounds` | `max_rounds` rounds were kept and violations are left | after the last round |

A round is a mark of the database (`Db::mark`, `Db::back_to`): taking it back undoes every commit of the three commands, so the design at the end has no more rule violations than at the start and no more antenna violations, whatever happens in a round. The rule violations are counted by the check of `route.eco` (or by `route.check` when no ECO ran) and compared with the count after the last round kept. Open nets after a round, from the ECO, take it back whatever the start was: a design that starts with open nets is left as it is (the ECO leaves them open), which is the safe side of a count that does not separate old opens from new ones. `require = clean` makes violations left an error (`RTE0076`); the whole step is under one mark, so an error of any kind (that one, a refusal of a command, a cancel) takes back every round and changes nothing. `report` returns the violations with the stop. A taken-back round is the warning `RTE0075` and the end is the note `RTE0074`.

The stop rules are our own: the bound on rounds is a parameter with no default (the corpus flow takes 5), and the other four follow from the demand that the result is never worse than the input.

Output per round: the antenna violations by layer before and after, the hops, the diodes, the cells moved, the nets routed again, the rule violations, the open nets, and the wire length and vias of the design after it; in total the same before and after, with the cell instances and the cell area. The corpus flow (`bench corpus pnr`) runs the step after `route.detailed` and before `finish.fillers`, with `timing.report` before it (`timing_pre_antenna`) so that the setup and hold worst slack before and after the repair (`timing_route`) are both in the record. Both timing steps read the wires of the extraction before them (`extract_pre_antenna`, `extract`), so the change in timing is that of the repaired wiring, the diode pins and the cells that moved.

### Measurements

Input: `ibex.minimal` (sky130, `bench corpus pnr`, release build), routed by `route.detailed` with no rule violation and no open net. `route.repair_antennas` with `max_rounds` 5, `reach_um` 10 and `fillers = refuse` stops with `clean` after two rounds, and both are kept (two runs gave the same figures).

| Round | Violations before | after | Hops | Diodes | Nets routed again | Rule violations | Open nets |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 111 | 2 | 86 | 19 | 58 | 0 | 0 |
| 2 | 2 | 0 | 1 | 1 | 5 | 0 | 0 |

Round 1 takes met1 from 1 to 0, met2 from 3 to 0, met3 from 97 to 2, met4 from 8 to 0 and met5 from 2 to 0; round 2 takes met3 from 2 to 0. In total the wire grows from 596749550 to 596865310 DBU (0.02 percent), the vias from 106106 to 106371, the cell instances from 13943 to 13963 and the cell area from 110902.6 to 110952.7 square microns. The antenna check after the repair finds no violation. The step takes 30.6 s wall and 236.7 s CPU, 1781 MiB at its peak (the detailed route of the same run: 126.6 s wall).

Timing, with the wires extracted before and after the repair: setup WNS -213.6 ps before and -210.8 ps after, setup TNS -424.7 and -407.6 ps (4 and 2 violating endpoints), hold WNS 121.6 and 121.1 ps. Both are on one extraction rule set. The setup figures of the design before any extraction (+3.7 ps) are those of estimated wires and do not compare.

On `cv32e40p.default` (sky130, same flow) the step takes 255 violations (met1 4, met2 3, met3 217, met4 19, met5 12) to 5 in round 1 (198 hops, 42 diodes, 115 nets routed again) and to 0 in round 2 (5 hops), with 0 rule violations and 0 open nets after each round. Wire grows from 805147005 to 805419780 DBU, vias from 150365 to 150928, cell instances from 20936 to 20978 and cell area from 158259.3 to 158364.4 square microns; setup WNS 394.1 to 396.2 ps, hold WNS 88.9 to 89.7 ps. The step takes 77.3 s wall and 680.5 s CPU, 3063 MiB at its peak (the detailed route of that run: 63.9 s wall, 830 s CPU). Without the repeated ECO run the first round left one net open and one rule violation, so it was taken back and the design kept its 255 violations.

On `cvfpu.full` (sky130, 157850 nets with two terminals or more, the second saved layout above, which has 20 rule violations: 16 shorts, 3 metal spacings, 1 minimum area) the step runs with `fillers = remove` and stops with `clean` after three rounds:

| Round | Violations before | after the hops | after the diodes and the ECO | Hops | Diodes | Nets with a diode | Rule violations | Open nets |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 6105 | 3262 | 130 | 2177 | 3952 | 1510 | 12 | 0 |
| 2 | 130 | 43 | 17 | 52 | 56 | 23 | 11 | 0 |
| 3 | 17 | 15 | 0 | 2 | 6 | 6 | 10 | 0 |

Wire grows by 9638.6 um of 8.70 m (0.11 percent) and the vias by 11777 of 1.32 million (0.9 percent). The 10 rule violations left are shorts. The reference tool agrees with the result: its antenna checker finds no violation (7120186 entries matched, none on one side only; 1554 ratios differ beyond the printed digit, by 1.7 percent at most), its rule checker confirms the same 10 shorts and no other violation, and the independent connectivity check finds 0 of 157850 nets open. The whole script (load, checks, repair, DEF) takes 19366 s CPU on 12 threads and 14.8 GiB at its peak.

On `ibex.full` (sky130, 207612 nets with two terminals or more, routed with no rule violation and no open net) the step runs with `fillers = refuse` and stops with `clean` after five rounds, which is all that `max_rounds` 5 allows:

| Round | Violations before | after the hops | after the diodes and the ECO | Hops | Diodes | Nets with a diode |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 5051 | 1684 | 144 | 3041 | 7837 | 1242 |
| 2 | 144 | 82 | 36 | 61 | 1108 | 81 |
| 3 | 36 | 13 | 4 | 23 | 52 | 12 |
| 4 | 4 | 3 | 1 | 1 | 3 | 3 |
| 5 | 1 | 1 | 0 | 0 | 1 | 1 |

The result has no rule violation and no open net. Wire grows by 41874.9 um of 13.31 m (0.31 percent), the vias by 24934 of 1.90 million (1.3 percent) and the cell area by 22524.1 square microns. The reference tool agrees: its antenna checker finds no violation (10571374 entries matched, 18 on its side only, all on `mcon` at 9 clock gate pins with a ratio near 0.05 against a limit of 3; 1791 ratios and limits differ beyond the printed digit, by 1.7 percent at most for ratios of 100 or more), and its rule checker confirms no violation. The whole script takes 19916 s CPU on 12 threads and 5.9 GiB at its peak.

The repair of `ibex.full` costs timing. With the redundant wire of closed loops cut in both layouts (327 nets before, 342 after, at most 3.4 um per net), setup WNS between registers goes from -449.9 to -739.1 ps and setup TNS from -307.2 to -343.1 ns (1090 to 1241 violating endpoints); setup WNS of the design, on a path to an output, goes from -4049.2 to -4055.9 ps and hold WNS from -3497.5 to -3502.6 ps. The cost is the load of the diodes: a wire of 1000 um on met4 that ends at one small gate has a side area ratio near 12700, and the diode term of the sky130 rule then asks for about 59 `diode_2` cells. Of the 14 nets on reported paths with the most load added (63 to 149 fF each), 13 have 43 to 61 diodes; the other has 6 and was routed again.

The cut does not change the timing. The timer solves a net whose extracted network has a loop as it is (the exact Elmore delays of the whole network, [Timing engine](/design/timing/timing-engine/)), so the layout of the input as routed and with the loops cut read the same: setup WNS between registers -427.70 and -427.71 ps, setup TNS -279.94 and -279.94 ns, 940 violating endpoints in both (one binary, one rule set, `timing.delay_calc = correlate`).

The consumers of the repaired design: `route.extract` extracts the new vias and wires (264322 to 265035 nodes); `io.write_verilog` writes the 20 diodes, each with its `DIODE` pin on the net of the gate; `equiv.netlist` proves 394 of 394 output bits of the RTL against the netlist of the design after `route.repair_antennas` and `finish.fillers`, with its diodes, taps and fillers in the text. These cells change no logic value, so the check [leaves them out](/design/equivalence-check/netlist/#cells-that-are-left-out) and counts them.
