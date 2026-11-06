---
title: Power grid
description: Supply nets, patterns, strategies and execution of the power grid, its check, tap and end cap cells, and the default sky130 plan.
---

## Decision

The power grid is built so that rings, macro connections and IR-driven refinement become new data later, not new commands. Three ideas are kept apart:

- a **pattern** describes geometry only;
- a **strategy** binds a pattern to nets, a region, via rules and blockages;
- **execution** builds what the strategies describe.

Every shape carries a use (`followpin`, `stripe`) in its segment row and a tag, the name of its strategy, in the record of the `pdn` extension, so a strategy can be removed and rebuilt alone. The steps are in `sc_floorplan::pdn`; each reads a snapshot and returns what to change, and its command in `sc-app` applies that in one transaction.

```mermaid
flowchart TD
  sn["floorplan.supply_nets"] --> plan["floorplan.pdn_plan: patterns and strategies"]
  tap["floorplan.tapcells"] --> exec
  plan -->|"pdn extension"| exec["floorplan.pdn: execution"]
  via["Generate via rules of the library"] --> exec
  exec -->|"special segments and vias"| chk["floorplan.pdn_check"]
  exec -.-> rm["floorplan.pdn_remove"]
```

## Commands

| Command | Kind | Does | Codes |
|---|---|---|---|
| `floorplan.supply_nets` | mutation | Declares the power and ground nets and the pin name patterns that connect the PG pins of the cells to them; reports PG pins that no pattern matches | `FLP0019` to `FLP0021`, `FLP0024`, `FLP0043` |
| `floorplan.pdn_plan` | mutation | Stores patterns and strategies in the `pdn` extension; with none given, the default plan of the `pdn` knobs | `FLP0022` to `FLP0024`, `FLP0035` |
| `floorplan.pdn` | mutation | Builds all strategies that are not built, or the named ones; commits once | `FLP0025` to `FLP0027`, `FLP0036`, `FLP0037`, `FLP0039`, `FLP0040`, `FLP0042` |
| `floorplan.pdn_check` | query | Every PG pin reaches the grid; no crossing lacks a via; no shape floats | `FLP0028` to `FLP0030`, `FLP0038` |
| `floorplan.pdn_remove` | mutation | Removes the shapes of strategies, by tag or by use | `FLP0025`, `FLP0031`, `FLP0039`, `FLP0041` |
| `floorplan.tapcells` | mutation | Adds well tap cells in a checkerboard and end caps at the row ends | `FLP0032` to `FLP0034`, `FLP0036` |

**Supply nets.** A PG pin is a pin of use power or ground in the library. It belongs to the first supply net, in declaration order, with a pattern (`*` any run, `?` one character) that matches its name; a power net that matches a ground pin, or the reverse, is `FLP0021`. The connection is a rule kept in the `pdn` extension, not a row of the pin table: the netlist keeps its signal nets only, so placement, timing and the netlist writers do not see a supply net as a signal net on every cell. The supply nets are scalar nets of the top module, made when the module has none of the name, so special wiring can name them. A PG pin that no pattern matches is the warning `FLP0020` with the count and the first ten. The patterns are matched once per master and without allocation (`tests/alloc.rs` of `sc-floorplan` counts the bytes), so the cost follows the masters, not the instances. Declaring the nets again drops the strategies that name a net the new list does not declare, with the warning `FLP0043` naming each strategy and net; their patterns stay.

**Patterns.** `rails` has a layer (not given: the lowest routing layer that holds a rail pin of a cell of the design) and takes the position and width of each rail from the cells: a PG pin shape on the rail layer that spans the whole cell width. `straps` has a layer, a direction, a width (even, so the centre line is on the DBU grid), the gap between the edges of two straps of one group, the pitch between groups and the offset from the lower or left edge of the region to the centre of the first strap.

**Strategies.** A strategy names a pattern, its nets (not given: every supply net, in declaration order), a region (not given: the core, the bounding box of the rows), the via rule of a layer pair (not given: the first generate via rule of the library for the pair, in file order, whose `WIDTH` ranges admit the two wires of the crossing) and blockages that apply on every layer.

**Execution.** `floorplan.pdn` builds the selected strategies in plan order:

- Rails: one path per row and rail pin of a net of the strategy, from the left to the right end of the row clipped to the region, at the pin's centre in the row's orientation. Rows of opposite orientation share the rail on their common edge; it is made once. Two masters of one site that place the rail of a net differently, or a rail centre half a DBU off the grid, are `FLP0026`.
- Straps: group `k` starts at $\mathrm{offset} + k \cdot \mathrm{pitch}$ from the region edge; net `i` of the group is $i \cdot (\mathrm{width} + \mathrm{spacing})$ further. A strap that leaves the region is left out. More than 1 000 000 groups is `FLP0025`. Straps run, along their length, over the rails of their nets that cross the region edge (the rails on the core edge are half outside), so those rails get a full overlap and a via; the positions stay measured from the region. Without that, the overlap with the edge rail of sky130 is 0.24 um high and no cut of `M1M2_PR` fits its enclosures. Build the rails before the straps for this to apply.
- Blockers: routing blockages of the design on the shape's layer, the obstruction and pin shapes of placed block instances on that layer, and the blockages of the strategy cut a path into the pieces that remain.
- Vias: every crossing of a new horizontal and an existing vertical shape (or the reverse) of one net on different layers gets a via between each pair of adjacent routing layers between them, centred in the overlap: a stacked via through the intermediate layers. A crossing with a blocker on any layer of its stack (cut layers included) gets none and is counted in the note `FLP0037`. A crossing where no cut fits one of the vias of the stack (a strap that ends inside a rail at a blocker) gets no stack and is counted in the note `FLP0042`; the check reports it as missing. A via of the same net, point and layer pair is made once: a stack that needs a via another strategy made records that via too (a stack of `m3` straps shares the `m1` to `m2` via of `m2` straps at the same place), and a via that no strategy made, read from a file for example, is used and not recorded.
- Generated vias: the cut size and the centre spacing come from the cut layer of the rule, the enclosure of each routing layer from its `ENCLOSURE` [@lefdef60]. Each enclosure pair may apply either way round; the choice with the most cuts in the overlap wins, and on a tie the first in the order (as written, as written), (as written, turned), (turned, as written), (turned, turned). The cut array has as many cuts as fit, with an even extent so it centres on the DBU grid. A layer pair without a generate rule is `FLP0027`. The via definition is a design via of the rule, named `<rule>_<cols>x<rows>_<enclosures>`, shared by all equal vias.
- Rows: segments and vias are special wiring with status `FIXED`, segments with the use `FOLLOWPIN` (rails) or `STRIPE` (straps), vias with the use of the strategy that made them. Power wiring read from a DEF is treated as fixed obstacles by the routers.

**Tags.** The record of a strategy lists the segments it built (net index, layer, ends, width) and its vias (net index, origin, via definition name, and the strategy of the shape the via lands on). It names no row, so compaction and a checkpoint load keep it valid. `floorplan.pdn_remove` deletes the live special rows equal to the records, the vias of other strategies that land on a removed strategy, and the via definitions that no via uses afterwards; a via that a kept strategy also records, and that does not land on a removed strategy, stays (`a_via_shared_by_two_strategies_stays_until_both_are_removed`); records whose row is gone give the note `FLP0031`. The plan and the supply nets cannot change while a strategy is built (`FLP0024`).

**Check.** `floorplan.pdn_check` checks connectivity on the special wiring of the supply nets:

- a PG pin of a placed instance with a shape on a routing layer must touch a shape of its net on that layer (`FLP0028`); well and substrate pins without such a shape are not checked, nor the PG pins of placed macros, which no pattern connects yet (the output counts them);
- a horizontal and a vertical shape of one net on different layers that overlap need a via of the net inside the overlap for each pair of adjacent routing layers between them, unless a blocker covers the stack (`FLP0029`); the blockers are the routing blockages and placed block shapes of the design; the blockages of a strategy are not, because they cut that strategy's own shapes when it is built (so no crossing of its shapes lies in them) and say nothing about the shapes of other strategies;
- the shapes of a net, joined where they touch on one layer and through vias, are one piece; every piece but the largest is floating (`FLP0030`).

With `require = "report"`, one note `FLP0038` gives the counts. The design rules of the PG shapes (width, spacing, enclosure, minimum area of the via metal on the intermediate layers) are not checked; that is the work of the design rule checker of the routing milestone.

**Decision: plan and execution are separate; the plan is stored data.** Evidence: a strategy that is data can be removed, rebuilt, compared and extended without a new executor. Revisit when: a flow needs a pattern the executor cannot express, for example a ring around a macro with its own pitch.

**Decision: supply connections are a rule, not netlist pins.** Evidence: the placer models every connected pin of a net, and the timer and the netlist writers read the pin table; a supply net on every cell would be a net of thousands of pins to all of them. The DEF reader already ignores the connections of `SPECIALNETS`; the writer states them from the rule: `io.write_def` writes each supply net with `( * pin )` for each PG pin name of the cells that belongs to it and `+ USE POWER` or `+ USE GROUND` (`sc_floorplan::pdn::supply::supply_pins`, the end-to-end test checks the lines). Revisit when: a consumer needs per-instance supply connections, such as several voltage domains or power switches.

**Decision: a tag is a record of geometry, not a column.** Evidence: a tag column in the segment and via tables would change the core checkpoint and every writer of those tables, and DEF cannot carry it; the record is one extension section and survives compaction because it names nets by name and shapes by geometry. Revisit when: other passes need tags on their own wiring, or a measurement shows the record too large (its size is proportional to the shapes built: 20 bytes or less per segment and per via before encoding).

No maintained Rust crate generates power grids or reads via rules; the work is geometry on the library model, a few hundred lines per step.

## The pdn extension

One checkpoint section `pdn.record`: a format byte (1), then the canonical postcard encoding of the supply nets, the patterns, the strategies and the record of each built strategy. The reader checks the format byte, the canonical form, unique names, the strap numbers (width above 0 and even, pitch above 0, spacing and offset 0 or more), non-empty regions and blockages, that each strategy names a pattern and declared supplies once each, one built entry per strategy, and every index. Layer indexes are checked against the library when a strategy is built (`FLP0027`). The extension follows the [extension sections](/design/platform/extension-sections/) rules; the checkpoint schema stays version 1.

## The sky130 default plan

With no patterns and no strategies, `floorplan.pdn_plan` stores three strategies over all supply nets: `rails`, `straps_v` (vertical) and `straps_h` (horizontal) on the three layers of `pdn.layers`, and gives the note `FLP0035` with the values. The knob defaults are the plan of the open sky130 high-density reference flow [@orfs-sky130hd-pdn]:

| Knob | Default | Source |
|---|---|---|
| `pdn.layers` | `met1`, `met4`, `met5` | follow pins on `met1`, straps on `met4` and `met5` [@orfs-sky130hd-pdn]; the rail width, 0.48 um, comes from the cells' rail pins, as the reference gives it |
| `pdn.v_width_um` | 1.6 | [@orfs-sky130hd-pdn] |
| `pdn.v_pitch_um`, `pdn.v_offset_um` | 27.14, 13.57 | [@orfs-sky130hd-pdn] |
| `pdn.v_spacing_um` | 11.97 | the reference gives no spacing; its default puts the second net half a pitch on [@openroad-pdn], so the gap is half the pitch less the width |
| `pdn.h_width_um` | 1.6 | [@orfs-sky130hd-pdn] |
| `pdn.h_pitch_um`, `pdn.h_offset_um` | 27.2, 13.6 | [@orfs-sky130hd-pdn] |
| `pdn.h_spacing_um` | 12.0 | as `pdn.v_spacing_um` |

The offset places the centre of the first strap from the lower left corner of the core, as in the reference [@openroad-pdn]. The reference connects `met1` to `met4` and `met4` to `met5`; here every crossing of one net on different layers gets a stack, which on this plan is the same two connections, because `met1` and `met5` run in one direction and do not cross. The supply nets of the reference are `VDD` and `VSS` with the patterns `VPWR`, `VPB` and `VGND`, `VNB`; the flows here name them `VPWR` and `VGND`.

## Tap and end cap cells

**Decision.** `floorplan.tapcells` follows the tap cell insertion of the open reference flow [@openroad-tap]. The pitch of a row is the tap width times the whole number of tap widths in twice the distance; on the bottom and top rows (the edge rows) in the distance once. A row in orientation `N` starts at half its pitch from its left end, an edge row and the other rows at their whole pitch, so the taps of adjacent rows alternate: a checkerboard. A position is snapped up to the site grid; when a placed instance, a placement blockage or an end cap covers it, the first free site within one pitch is taken (the reference searches near the position too), and a position without one is counted in the note `FLP0034`. With `cover = "fixed"` only fixed instances cover a position, for taps put in after the macros are placed and fixed: a tap may then land on a movable cell, and `place.legalize` with `scope = "illegal"` moves the cell (`with_fixed_covers_a_tap_lands_on_a_movable_cell`). Each placed instance and placement blockage is given to the rows it meets by a binary search on the rows sorted by their lower edge, each row sorts and merges its covered intervals, and a position is tested by a binary search that skips to the end of the cover in the way; the cost is the covers times the rows they meet plus the positions times a logarithm, not the rows times the instances (`tap_covers_are_matched_to_the_rows_they_meet_only` counts the pairs). With an end cap master, an end cap goes to each end of each row, before the taps, where it is free. The cells are fixed, take the row's orientation and are named `TAP_<row>_<k>`, `ENDCAP_<row>_L` and `ENDCAP_<row>_R`. The tap master must be of class `CORE WELLTAP` and of the row site, both masters must allow the row orientations, and the distance must be at least the tap width (`FLP0032`).

The masters and the distance have no default. The sky130 reference flow uses `sky130_fd_sc_hd__tapvpwrvgnd_1` every 14 um and no end cap master [@orfs-sky130hd-tap]; the examples and the end-to-end test use these values.

**Evidence.** The positions are those of the reference source [@openroad-tap]: interior pitch $w \lfloor 2d / w \rfloor$, edge pitch $w \lfloor d / w \rfloor$, start at half the pitch for `N` rows and at the pitch otherwise. The hand-computed test `taps_form_a_checkerboard` (a 100 DBU tap, distance 1000 DBU, four rows of 5000 DBU) gives taps at 1000 to 4000 every 1000 on the edge rows, 2000 and 4000 on the `FS` row and 1000 and 3000 on the `N` row.

**Revisit when:** macros cut rows (the reference also treats rows next to a macro as edge rows and places end caps along the macro), a technology gives the well tap rule as a design rule to read instead of a distance, or a technology needs corner or boundary cells.

## Evidence

- Unit tests in `sc-floorplan` (`pdn/tests.rs`, a hand-made technology of three routing layers, a 100 by 1000 DBU site and four rows of 5000 DBU): one rail per row edge at the pin centre and width (`a_rail_per_row_at_the_cell_pins`), straps at offset and pitch in net order (`straps_follow_pitch_offset_and_net_order`), twelve vias at the crossings of one net and none where a `VDD` strap crosses a `VSS` rail, with the cut arrays 1 by 2 and 1 by 1 (`vias_at_crossings_of_one_net_only`), a stack of two vias at each crossing of `m1` rails and `m3` straps (`a_crossing_over_two_layers_gets_a_stacked_via`), blockages that cut straps and skip a via (`blockages_cut_shapes_and_skip_vias`), a strategy blockage and macro pins that cut rails (`a_strategy_blockage_and_a_macro_cut_the_rails`), removal by tag and by use with the vias of the other strategy (`remove_by_tag_and_by_use`), the three check findings on a broken grid (`check_finds_unreached_pins_missing_vias_and_floating_shapes`), tap positions, end caps, blocked rows and names, the same plan from two equal designs, and a test that raises each code `FLP0019` to `FLP0034`, `FLP0036`, `FLP0037`, `FLP0039`, `FLP0040` and `FLP0042`. The `sc-app` unit tests raise `FLP0035` (the default plan, with its values), `FLP0038`, `FLP0041` and the `clean` error of `floorplan.pdn_check`, and undo `floorplan.pdn` to the design before.
- Mutations checked: the strap base without the offset fails `straps_follow_pitch_offset_and_net_order`; a via made for any net at a crossing fails `vias_at_crossings_of_one_net_only`; blockers left out of the rails fail `a_strategy_blockage_and_a_macro_cut_the_rails`; removal without the vias of other strategies fails `remove_by_tag_and_by_use`; the edge rows at the interior pitch fail `taps_form_a_checkerboard`.
- End to end on sky130 (`sc-app` `tests/it/pdn_sky130.rs`): the generated mapped netlist of 2000 cells, `floorplan.init` at utilisation 0.5, the supply nets, tap cells every 14 um, the default plan, `floorplan.pdn`, global placement and legalisation, then `floorplan.pdn_check` with `require = "clean"` passes and `place.check` finds the placement legal. The rails sit at every row edge, 0.48 um wide; the straps at the pitches and offsets of the table; the vias are `met1` to `met4` stacks and `met4` to `met5`. Measured: 60 rows, 61 rails, 22 straps, 335 stacks of three vias at the rail crossings, 61 vias between `met4` and `met5`, and 341 tap cells. The DEF written as 5.8 reads back with equal special segments, vias and via definitions, and writing it again gives the same text.

## Later patterns

Rings, macro connection patterns, regions with their own pitch, and a grid refined from IR-drop analysis come as new pattern kinds or plan changes with the same executor. The analysis changes the plan and `floorplan.pdn` runs again. The comparison of strap pitch against routability and IR drop is listed on the [extension points](/design/routing/extension-points/) page.
