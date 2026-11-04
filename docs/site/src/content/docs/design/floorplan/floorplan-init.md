---
title: Floorplan init
---

## Decision

`floorplan.init` makes the die, the placement rows and the I/O pins of a netlist from its cell area. The planning is `sc_floorplan::init`, which reads a snapshot and returns a plan; the command applies the plan in one transaction, so a failed run opens none and the epoch stays.

- **Required parameters.** `utilisation` (above 0, at most 1), `aspect_ratio` (core height over core width, above 0) and `core_margin_um` (0 or more) have no default. No publication gives one: they are choices of the design, so the flow states them. A value out of range is `FLP0001` naming the parameter; a missing value is a parameter error of the command.
- **Core.** Core area is the sum of the instance areas of the top module over `utilisation`. An instance area is the master size in DBU, width times height, summed in exact integer arithmetic. Width is $\sqrt{\mathrm{core\_area} / \mathrm{aspect\_ratio}}$ and height is $\mathrm{width} \cdot \mathrm{aspect\_ratio}$. Width is rounded up to whole sites and height to whole rows, so the built utilisation is a little below the request. An instance of a pad, cover or ring master (not a row-based standard cell) is `FLP0005`, and so is an instance of a block master unless `macros` is given; an instance of a module is `FLP0006`, so no area is left out silently. A top module without cells is `FLP0007`.
- **Macros.** The optional `macros` parameter (`movable` or `fixed`) accepts instances of block masters. Their area (width times height of the master) is added to the cell area before the division by `utilisation`; the plan reports the cell area and the block area apart. `movable` leaves them unplaced for the mixed-size placer. `fixed` places and fixes them with orientation `N` along the bottom edge of the core: left to right in instance order from the left edge of the core, each at the next whole site, in shelves; a macro that does not fit in the width starts a new shelf above the tallest macro of the one before, rounded up to whole rows. The packing is our convention, not a published one. A block wider or taller than the core, or one that the shelves cannot fit, is `FLP0016`. Instances of masters with the `sc_abstract` property give the note `FLP0017` and are listed in `estimated_macros` of the output. Without the parameter there is no default: a block instance is `FLP0005`.
- **Row cap.** More than `MAX_ROWS` = 100 000 rows is `FLP0012`, checked before any row exists. See the evidence for the memory per row and the size of the cap.
- **Die.** The die starts at (0, 0). The margin in DBU is the ceiling of `core_margin_um` times the DBU per micron (a product within `1e-9` times the DBU per micron of a whole number counts as that number, the tolerance of `DbuPerMicron::to_dbu`). It is then rounded up to whole sites in x and whole rows in y and added on each side, so the core origin is on the site grid and the margin is never below the request. A margin above the coordinate range is `FLP0014`; a die past the range is `FLP0008`.
- **Site.** The only `CORE` site of the library set, or the site named in `site`. None, several without a name, or a name that is not a `CORE` site is `FLP0002`, which lists the candidates. A site whose width or height is not above 0 is `FLP0013` (the `.sclib` validation does not check site sizes).
- **Rows.** `ROW_0`, `ROW_1`, ... from the bottom, each as wide as the core, with the origin at the left edge of the core. Orientations alternate `N`, `FS` from the bottom row.
- **I/O pins.** One pin per live port of the top module (a vector port has one pin per bit), in port ID order, on the closed boundary of the core. The boundary is walked counter-clockwise from the lower-left corner: bottom edge to the right, right edge up, top edge to the left, left edge down. Pin `i` of `n` sits at distance $(2i + 1)\, P / (2n)$, rounded down, from the start, `P` being the perimeter. The pin is on `io_layer`, which must be a routing layer (`FLP0003`), with a square shape of the layer width centred on the point, orientation `N` and status `Placed`.
- **Track snapping.** If the layer has a pitch on an axis, the coordinate along the edge moves to the nearest track (a tie goes up), and back one pitch if that is past the edge. An edge that holds no track keeps the coordinate, and one note `FLP0015` gives the number of such pins. Two pins on one point (after snapping, when the layer has a pitch) are `FLP0011`.
- **Existing floorplan.** A die, a live row or a live I/O pin is `FLP0004`; the command never overwrites. A flow removes them first or skips the step.
- **Facts.** It needs `library` and `netlist`, provides `floorplan` and invalidates `placed`, `legal` and `parasitics`. It is undoable.
- **Checks first.** Parameters, library, top module, existing floorplan, site, layer and instances are checked before the sizes are computed; nothing is written before the plan is complete.

No crate applies: the step is arithmetic on the library sizes. No maintained Rust crate for floorplanning exists that would carry the convention above, and the work is a few hundred lines.

## Provenance of the choices

| Choice | Source |
|---|---|
| Row form (site, origin, count, step) | [@lefdef58, p. 604] (DEF `Rows`) |
| Origin is the lower-left corner of the first site | Our inference. The text [@lefdef58, p. 604] says `origX origY` is "the location of the first site in the row"; the `ROW` example [@lefdef58, Figure 1-18, p. 75] is consistent with it. |
| `N` and `FS` as the row orientations | The text says "Applications typically create only N (or FS for flipped) row orientations for horizontal standard cell rows" ([@lefdef58, chapter 1, the lead-in before Example 1-6, p. 43]) |
| Alternation starting with `N` on the bottom row | Our convention. The text names the two orientations, not their order. |
| Utilisation, aspect ratio, margin | No published default; required parameters |
| Margin rounded up to whole sites and rows | Proposed, so the core origin is on the site grid |
| I/O pin spacing $(2i + 1)\, P / (2n)$ counter-clockwise from the lower-left corner | Proposed, to be measured on ISPD 2005 (the HPWL gate); no tuning parameter |
| Half-step offset of the first pin, tie-up snap, pin orientation `N`, square pin shape of the layer width, status `Placed` | Stated conventions, proposed, not published |
| `MAX_ROWS` = 100 000 | Our bound, see the evidence |

## Evidence

- Row cap. Measured with a temporary test at 1 000 000 rows (resident memory before and after, `/proc/self/statm`, test profile at opt-level 1): the plan takes 137 bytes per row, and applying it in a transaction adds 357 bytes per row, about 0.5 KB per row in all. At the cap of 100 000 rows that is about 50 MB. A sky130 high-density row is 2.72 um high, so 100 000 rows is a die 272 mm high, eight times the height of a 33 mm reticle field (an engineering figure, not from a cited source). The largest sky130 design the repository holds is the 20-cell test netlist; the row counts of the ISPD 2005 benchmarks were not available here (the archives are not fetched), so the cap is sized from the sky130 row height only and the ISPD 2005 gate must confirm it. The error message gives the row count and the cap.
- Hand values in `sc-floorplan` (`init/tests.rs`): four cells of 40 by 10 DBU on a 10 by 10 site at utilisation 0.5 and aspect ratio 2 give a core of 40 by 80 (4 sites by 8 rows); at aspect ratio 1 the 56.57 DBU side rounds up to 60. A margin of 15 DBU rounds up to 20 and gives a die of 80 by 120; 10.5 DBU rounds up to 11 and then to 20 (half to even would have given 10, below the request). Rows alternate `N` and `FS` at y = 0, 10, 20, ... Eight ports on a 40 by 80 core sit at (15, 0), (40, 5), (40, 35), (40, 65), (25, 80), (0, 75), (0, 45), (0, 15); on a layer of pitch 10 they move to (20, 0), (40, 10), (40, 40), (40, 70), (30, 80), (0, 80), (0, 50), (0, 20). `io_pins.rs` has the same eight-pin case on a 400 by 200 core and the edge without a track. Boundary cases: a core and die ending exactly at `i32::MAX` is allowed, one DBU more is `FLP0008`, and a core that ends at `i32::MAX` while core plus margin does not is `FLP0008`. Each code `FLP0001` to `FLP0015` has a test that raises it and checks its message.
- Mutations checked: rows starting with `FS` fail `rows_alternate_orientation`; rounding the width down fails `core_area_from_utilisation_hand_value`; the coordinate check `Dbu::try_from` replaced by `as i32` fails `a_die_one_past_i32_max_is_flp0008` and `a_core_that_fits_while_core_plus_margin_does_not_is_flp0008`; dropping the range check of `whole` fails `margin_past_the_coordinate_range_is_flp0014` and `huge_die_is_flp0008`.
- Tests with the sky130 high-density library in `sc-app` (`floorplan/tests.rs`): the flat 21-cell netlist with 10 top ports gets a die, rows alternating `N` and `FS` from y = 2720, and 10 pins on `met2` on the core boundary in port order; the built utilisation is between 0.4 and 0.5 for a request of 0.5; a failed run leaves the epoch and the design; undo restores the design bit for bit; a second run is `FLP0004`; the library has two `CORE` sites (`unithd`, `unithddbl`), so a run without `site` is `FLP0002`.

## Revisit when

- A published default for utilisation, aspect ratio or margin appears, or a flow needs one.
- Pin placement should follow connectivity (a pin placer replaces the even spacing), or a design needs pins on one side only.
- Macro placement lands (halos, channels, connectivity-driven positions replace the shelves of `fixed`), or the flow needs a floorplan from a DEF die.
