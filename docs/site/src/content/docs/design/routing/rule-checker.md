---
title: Rule checker
description: The design rule engine sc-drc, its rule queries and checks, its windows, the survey behind them and its gate against the OpenROAD checker.
---

## Decision

`sc-drc` is one rule engine with two faces: rule queries for the search of the detailed router, and checks over the shapes of a design, full or by region after edits. The router asks it for rule values and violations; there is no second implementation of any rule.

```mermaid
flowchart LR
  lib["Library: LayerRules"] --> tech["Tech: rules per layer"]
  tech --> q["Rule queries: spacing, end of line, cut, enclosure, step, area, width"]
  q --> router["Detailed router"]
  design["Design: wiring, pins, obstructions, blockages"] --> shapes["Shapes with owner and class"]
  shapes --> eng["Engine: polygons and region index"]
  tech --> eng
  eng --> win["Windows by cost"]
  win --> chk["check_region per window, in parallel"]
  chk --> v["Violations in canonical order"]
  edit["Edits"] --> eng
  router --> edit
```

`route.check` is the query on top of it. `require` is `clean` or `report`, `scope` is `routed`, `wiring` or `all`, neither has a default, and `violations_out` writes every violation with its code, rule, layer, rectangle and owners. A violation also carries what the check compared, when its rule kind compares one number with a limit (`Measure`): the spacing along one axis, the distance between two corners as its `dx` and `dy`, a width, or an area, each with the value the rule requires, in whole DBU (DBU squared for an area), so a violation stays exact and ordered. Metal spacing, end-of-line spacing (not when it applies by a short parallel run length), edge-to-edge cut spacing, corner spacing, minimum width, minimum area and minimum enclosed area have one; a short, a cut short, an enclosure, a step, the grid, rect only, a cut table, minimum cut, keep-out, non-sufficient metal and centre-to-centre cut spacing (its distance is in half units) have none. The values are those the check already computes, so they cost 16 bytes a violation and no work. The canonical list keeps one violation per layer, rectangle, rule kind and owners, the one with the largest requirement. A served view runs `route.check` on a job of the view and lists its violations as the markers of `design.find` (see [DRC markers](/design/tools-and-ui/drc-markers/)).

## Rules

One code per rule kind. The meaning of each comes from the LEF/DEF reference [@lefdef60]; how a violation is measured and drawn follows the reference checker [@openroad-drt-gc] so that the two can be compared rectangle by rectangle.

| Code | Rule | Statement | Rectangle |
|---|---|---|---|
| `DRC0001` | Short | Different owners overlap or touch on a routing layer | The common part, one unit wider where it has no extent |
| `DRC0002` | Cut short | Two cuts overlap or touch | The common part |
| `DRC0003` | Minimum width | `WIDTH`, `MINWIDTH`: the slices of the polygon in each direction | The slice |
| `DRC0004` | Metal spacing | `SPACINGTABLE PARALLELRUNLENGTH`, `SPACING`, `SPACING RANGE`, the [routing spacing tables](#routing-spacing-tables) of `LEF58_SPACINGTABLE` | The space between two maximal rectangles |
| `DRC0005` | End of line | `SPACING ENDOFLINE`, with `PARALLELEDGE` | The space between the line end and the metal |
| `DRC0006` | Cut spacing | Cut `SPACING`, with `CENTERTOCENTER` or `SAMENET` | The space between the cuts |
| `DRC0007` | Via enclosure | `ENCLOSURE`, with `ABOVE`, `BELOW`, `WIDTH` | The cut, on the metal layer |
| `DRC0008` | Minimum area | `AREA` and `LEF58_AREA` ([Area rules](#area-rules)) | The box of the polygon |
| `DRC0009` | Minimum enclosed area | `MINENCLOSEDAREA` | The box of the hole |
| `DRC0010` | Minimum step | `MINSTEP` with `MAXEDGES` | The box of the end points of the short edges |
| `DRC0011` | Manufacturing grid | `MANUFACTURINGGRID` | The maximal rectangle |
| `DRC0012` | Non-sufficient metal | The reference checker's rule for a neck of one owner: the diagonal of an overlap below the minimum width | The overlap |
| `DRC0013` | `LEF58` end of line | `LEF58_SPACING ENDOFLINE` with `WRONGDIRSPACING`, `ENDPRLSPACING`, `ENDTOEND`, `PARALLELEDGE`, `MINLENGTH`, `MAXLENGTH` | The space between the line end and the edge it faces |
| `DRC0014` | End-of-line keep-out | `LEF58_EOLKEEPOUT`, [with its clauses](#end-of-line-keep-outs) | The space between the line end and the part in the region |
| `DRC0015` | Corner spacing | `LEF58_CORNERSPACING CONVEXCORNER` with `CORNERONLY`, `CORNERTOCORNER`, `EXCEPTEOL`, equal spacings in x and y | The space between the two corners |
| `DRC0016` | Rect only | `LEF58_RECTONLY`: a concave corner | Each maximal rectangle of the polygon within the minimum width of the corner |
| `DRC0017` | Cut class spacing | `LEF58_SPACINGTABLE CUTCLASS`, with `PRL`, `CENTERTOCENTER`, `SAMENET`, `SAMEMETAL` | The space between the cuts |
| `DRC0018` | Cut class enclosure | `LEF58_ENCLOSURE CUTCLASS`, plain and `END`/`SIDE`, with `ABOVE`, `BELOW`, `WIDTH` | The cut, on the metal layer |
| `DRC0022` | Enclosure at a line end | `LEF58_ENCLOSUREWITHEOL` ([Line end enclosures](#line-end-enclosures)) | The cut, on the routing layer |
| `DRC0023` | Spacing between cut layers | `LEF58_SPACINGTABLE` with `LAYER` ([Spacing between two cut layers](#spacing-between-two-cut-layers)) | Between the two cuts, their overlap when they overlap, on the upper cut layer |
| `DRC0024` | Adjacent cut spacing | `SPACING ... ADJACENTCUTS`, classic and `LEF58_SPACING` ([Adjacent cut rules](#adjacent-cut-rules)) | Between the two cuts |
| `DRC0019` | Minimum cut | `MINIMUMCUT`: a cut on metal at least as wide as the rule, with `FROMABOVE`, `FROMBELOW`, `LENGTH` | The space between the wide metal and the cut |
| `DRC0020` | Right way on grid | `LEF58_RIGHTWAYONGRIDONLY`: a regular wire in the preferred direction whose centre line is not on a track | The wire |
| `DRC0021` | Cut join | An obstruction cut on the metal of two owners | The cut |
| `DRC0025` | No mask | A shape without a mask on a layer with several masks ([Masks](#masks)) | The shape |
| `DRC0112` | Open port | A port of a pin that must be joined with no connection by routed metal ([Ports that must be joined](#ports-that-must-be-joined)) | The shapes of the port |
| `DRC0113` | Via in pin | A pin that only a via inside it may reach, with a planar connection or a via beside it ([Pins reached by a via inside them](#pins-reached-by-a-via-inside-them)) | The shapes of the pin on the layer |
| `DRC0026` | Mask of the track | `LEF58_RIGHTWAYONGRIDONLY CHECKMASK`: a wire of another mask than its track | The wire |

`DRC0018` takes its rules from the widest metal rectangle of the owner that holds the cut (the rules of the largest `WIDTH` at most its width; none, no rule) and holds when any rectangle that holds the cut meets one of them, as the reference checker does [@openroad-drt-gc].

`DRC0015` takes the last row whose `WIDTH` is below the width of the rectangle that has the corner. A rectangle not wider than the first `WIDTH` has no row and no violation [@lefdef58nov24].

A stored rule without a check gives the note `DRC0101` naming the layer and the statement. The rules with that note are the density rules, `MAXWIDTH`, `ENCLOSURE` with `EXCEPTEXTRACUT` or `LENGTH`, `MINSTEP` with a corner kind or a length sum, `LEF58_ENCLOSURE` with `EOL` or without a class, `LEF58_WIDTHTABLE`, `LEF58_RIGHTWAYONGRIDONLY` on a layer that is no routing layer, `CHECKMASK` of that rule for wires wider than the default width, a keep-out with both `TWOSIDES` and `SAMEMASK` (its mask part), `LEF58_PITCH` and `MINSIZE`, and the cut `LAYER` tables of the forms listed under [Spacing between two cut layers](#spacing-between-two-cut-layers). `LEF58_RIGHTWAYONGRIDONLY`, the routing tables, `LEF58_PITCH` and `MINSIZE` are also not in the shape checks of the reference checker [@openroad-drt-gc], so the gate has no list to compare them with. An `EXCEPTLINEENDGAP` without a condition that can hold, and `RIGHTWAYONLY` or `WRONGWAYONLY` on a layer without a direction have this note too; in each case the keep-out applies. A layer whose masks are not read ([Masks](#masks)) and a layer with one mask also name every mask clause. A new rule adds a field to `LayerTech`, fills it in `Tech::new` and adds its check in `check.rs` or `lef58.rs`, and the queries read the same field.

`DRC0021` reads an obstruction shape as a cut only when it has the size of a cut of the layer: the width and length of one of its `LEF58_CUTCLASS` classes, in either orientation, or on a layer without classes its `WIDTH` on both sides (the minimum width of a cut, and in most technologies the only legal size [@lefdef58nov24]). An abstract blocks a cut layer with rectangles of other sizes, such as one over a whole cell or a keep-out at a pin, and wires of different nets may pass below and above those. A layer with neither classes nor `WIDTH` has no cut size, so no shape of it is read as a cut. The reference checker has no such rule.

`DRC0020` is a rule of the wire, so it reads the regular path segments of the design and not the shapes of the engine: a via enclosure that is long in the preferred direction is no wire. The tracks are those of the design (`TRACKS`, else the default rule of the floorplan over the die); a layer with the rule and no tracks gives the note `DRC0106` and is not checked. Only a segment in the preferred direction is checked, so a short wrong-direction jog from an off-track via to the track passes, as does a via off the tracks; the rule asks for the right way on the grid, and the reference router builds no preferred-direction edge off the tracks of such a layer and allows an off-grid via at an access point only [@openroad-drt-grid]. The reference checker has no shape check for the rule, so there is nothing to compare the count with. The check is one parallel pass over the segment table in fixed chunks, the same at any thread count.

An owner is a net, the obstructions of an instance, a routing blockage, an unconnected signal pin or the unconnected power or ground pins. A cell pin without a net takes the supply net of the rule of `floorplan.supply_nets`, since the supply connections are not pin rows. A cut keeps its own polygon, and equal cuts of one owner are one.

**The net of a cut.** A cut is electrically part of the metal it joins. A cut of a net, a pin, the floating supply or a blockage is its owner's. An obstruction carries no net (a LEF `OBS` has no connectivity [@lefdef58]), so a cut of an obstruction is part of the net of the metal it lands on: the one owner, other than an obstruction or a blockage, whose metal overlaps it on the routing layer below or above. When no such metal or the metal of two owners overlaps it, it has no net and only its own obstruction's metal counts. The enclosure (`DRC0007`, `DRC0018`) is met by the metal of that net or of the cut's owner, so a via enclosed only by another net's metal stays a violation. Two equal cuts of one net are one cut; other cuts that overlap or touch stay a cut short (`DRC0002`), also of one owner. Same-net cut spacing reads the same net.

**Decision: an obstruction cut takes the net of its metal.** Evidence: a sky130 hd cell draws its rail as `li1` and `mcon` in `OBS` and the `met1` rail as the `VPWR` or `VGND` pin (`sky130_fd_sc_hd__nand2_1` in the merged LEF of the reference flow). With the owner alone every rail cut lacked its `met1` (`ENCLOSURE ABOVE 0.03 0.06`, met by the 0.48 µm rail), and the equal rail cuts of two cells in flipped rows were a cut short. On ibex.minimal sky130 after `finish.fillers`, whose router result is clean, the scope `all` gave 345,762 enclosures on `met1` and 171,870 cut shorts on `mcon`, each one rail cut on a row boundary; with the net of the cut it gives none, the same at 1 and 8 threads. The reference checker has no say here: it skips every pair of two fixed shapes and has no check of a plain `ENCLOSURE` [@openroad-drt-gc]. Revisit when: a library gives its cuts as pin shapes, or a checker of the cell layout (`GDS`) disagrees.

**Decision: non-sufficient metal needs wiring at the neck.** `DRC0012` is the reference checker's rule, not a LEF rule, and it skips a neck without a routed shape [@openroad-drt-gc]; under the scope `all` a neck of cell shapes alone is not checked by it, and the width of the cell's own layout is the `WIDTH` rule. Evidence: the `Q` pin of `sky130_fd_sc_hd__dfxtp_1` and `dfxbp_1` has two maximal rectangles that overlap in 110 by 80 nm (diagonal 136 nm, below the `li1` width of 170 nm), but the shortest distance across the neck, between the concave corners at (7.105, 1.445) and (7.215, 1.575) µm of the master, is 170.3 nm, so the pin meets the width. These necks were the other 301 violations of the scope `all` on ibex.minimal; none is left. Revisit when: a neck of a library cell breaks the width measured exactly.

**Scope.** A shape outside the scope is fixed: a pair of two fixed shapes is not checked, and a shape rule needs a part of the polygon in the scope. `routed` is regular wiring, the scope of the reference checker; `wiring` adds special wiring, so the power grid is checked against itself and against the pins; `all` adds the shapes of cells and I/O pins. For minimum area one shape of the polygon in the scope is that part, also when fixed shapes cover it; a polygon of fixed shapes alone is not checked. The reference checker skips the minimum area of a polygon that has a fixed edge [@openroad-drt-gc], so `routed` reports small polygons of a pin with routed metal that the reference does not.

**Decision: the scope is a required parameter.** Evidence: on a sky130 design the pairs of two cell shapes are the library's matter and the reference checker leaves out every fixed pair, while a check of the power grid needs them in. Neither is a safe default. Revisit when: a flow always asks for the same value.

## Ports that must be joined

`route.check` reports a port of a pin with `LEF58_MUSTJOINALLPORTS` that no routed metal joins to the rest of its net (`DRC0112`) [@lefdef58nov24]. It is the one rule of connectivity of the checker, and it reads which pin a shape belongs to (`sc_drc::ports`). For each net with such a pin, the regular and special wires and vias that touch are one piece; a cut joins the routing layer below and above it. Each port of such a pin, and each other pin and I/O pin as a whole, joins the pieces that meet its shapes. The shapes of two ports are never a connection. A port is open when no routed metal joins it to the piece that holds the most ports and pins. It is reported under every scope. A pin without a net is not reported. A net with an open load and joined ports gives no violation: open nets are the router's count (`RTE0023`).

## Pins reached by a via inside them

`route.check` reports a connection that breaks `LEF58_VIAINPINONLY` (`DRC0113`): "at least one cut of a via must be dropped inside the original pin shapes to connect to the pin, and a planar connection to the pin is not allowed" [@lefdef58nov24]. It reads which pin a shape belongs to, as the check of open ports does (`sc_drc::via_in_pin`).

- **A cut inside a pin.** The shapes of the pin on the metal layer below or above the cut cover it. A square cut of size CS wider than the minimum width W of that layer is inside when they cover CS along x and W along y about its centre, or W along x and CS along y [@lefdef58nov24]. `cut_inside` is the one definition: pin access, the router and the checker call it. A pin may have shapes on both layers, as a clock pin of a sky130 clock gate has two `li1` ports and a `met1` strap.
- **A planar connection.** Per pin (per port of a pin that must be joined) and routing layer of its shapes, the check takes the routed metal of the net on that layer that touches the pin, and all routed metal of the layer that touches that. It breaks the rule when a rectangle of it holds the centre of cuts none of which is inside the pin, or when it touches another pin or port of the net that does not itself touch this pin.

**Decision: metal that connects nothing is allowed.** The reference forbids a planar connection. Metal of the net on the layer of the pin that leads to another via or pin is one, also beside a legal via: the net is then joined to the pin on its layer. The pad of a via with a cut inside the pin, and a patch of wire from it (minimum area, line end enclosure), touch the pin and connect it to nothing else. The reference itself says that "the pin shapes can be extended for metal alignment purpose" [@lefdef58nov24]. Revisit when: a library or a reference checker rejects such a patch.

It is reported under every scope, and a pin without a net is not reported. Power and ground pins are not read.

## Masks

The checker decides whether a masked layout is legal. `Tech::new` reads the masks of the shapes; `route.check` and the DRC markers of the viewer use it. The detailed router and the ECO route use `Tech::reading_masks`: they read masks on the layers where they [give wires one](/design/routing/detailed-routing/#masks), and on no other. Pin access and the legality check of the antenna repair use `Tech::ignoring_masks`: they read none, and their notes say which clauses they do not judge. A layer is checked by mask when it has several (`MASK` of the layer).

- **Every shape needs a mask** (`DRC0025`): regular and special wires, via rectangles, cell pins and obstructions, in the scope of the check. Routing blockages, and cut obstructions that are not of a cut size, are keep-outs and not metal. The database keeps no `MASK` of `PINS`, so I/O pin shapes are not reported; the note `DRC0110` counts them. A via has the masks of its own `MASK viaMaskNum`; with several cuts the digit is that of the bottom-most, then left-most cut, and the others keep their distance to it in the via definition [@lefdef58nov24]. A cut without a mask in a definition stays without one.
- **Nothing is guessed.** A mask clause is judged only when the masks it asks about are known. Against a shape without a mask a `SAMEMASK` part says nothing; the shape has its own violation.
- **Plain rules hold for every pair.** A rule without a mask clause holds whatever the masks are. A `SAMEMASK` routing table adds its spacing for two shapes of one mask, and the larger value counts. The cut tables differ: the reference gives the tables without `SAMEMASK` to cuts of different masks, so for two cuts of one mask the `SAMEMASK` tables take the place of the others of their kind (with or without `SAMENET` and `SAMEMETAL`) [@lefdef58nov24].
- **Same-mask metal is the union per mask.** Same-mask spacing is measured between the unions of the touching shapes of one owner and one mask, so a polygon of two masks also has its parts of one mask checked against each other, also across metal of the other mask.
- **Line ends and corners are those of the polygon**, and their mask is that of the metal behind the edge or at the corner.

**Decision: touching shapes of one net may differ in mask.** The reference gives a mask to each shape, not to a net or a polygon: DEF `MASK maskNum` "specifies which mask for double or triple patterning lithography to use for the next wire or RECT" in a routing path, so consecutive wires of one path can differ, and it states no rule against that [@lefdef58nov24]. No statement of the LEF syntax forbids the overlap of two masks. Revisit when: a technology states a rule for it, such as where two masks may meet or how much they must overlap.

| Clause | Reading |
|---|---|
| `SPACINGTABLE ... SAMEMASK` (routing) | Between two shapes of one mask |
| `TWOWIDTHS MASK n` | Between two shapes of mask `n` |
| `SAMEMASK` of a cut class table, with and without `LAYER` | Between two cuts of one mask number, also across two cut layers |
| `SAMEMASK` of `ENDOFLINE` | The edge faced has metal of the mask of the line end |
| `PARALLELSAMEMASK` | Only a parallel edge of metal of the mask of the line end counts |
| `CONVEXCORNER SAMEMASK` | The metal at the two corners shares a mask |
| Keep-out `MASK n` | Line ends of mask `n` |
| Keep-out `SAMEMASK`, `DIFFMASK`, `MASK n SAMEMASK` | The metal in the window has the mask of the line end, or another one |
| Keep-out `TWOSIDES` | Only when metal of another mask lies on both sides, beyond both ends of the edge; that metal is reported. Metal straight ahead is on no side |
| `LINEENDGAP MASK n` | Both line ends are of mask `n` |
| `AREA MASK n` | For polygons with metal of mask `n`; a polygon of two masks needs the larger area |
| `ENCLOSUREWITHEOL MASK n` | The metal that ends beyond the cut is of mask `n` |
| `METALMASK n` of `ADJACENTCUTS` | A side is short only when its metal is of mask `n` |
| `CHECKMASK` | A wire of at most the default width has the mask of its track (`TrackPattern::mask_at`). The reference lets a wider wire take the other mask where that blocks fewer tracks, which is not judged. Tracks without a mask say nothing (`DRC0111`) |

**Limits.** The DEF reader does not keep `MASKSHIFT` of components (it notes the loss), so the checker reads the masks of the LEF for a shifted instance. The plain `LEF58_SPACING ... SAMEMASK` statements are not read by the LEF reader, so their spacing is not checked.

**Cost.** A stored shape is 32 bytes with or without masks: the mask takes the padding. On a layer with one mask no new work is done. On a layer with several, the mask pass runs only with a same-mask table, and builds a union only for the polygons of more than one mask.

Evidence for a design without masks: `route.check` on the routed Ibex of `bench/reference/ibex-routed` (sky130, 1 272 498 shapes), the tree with mask checks and the one before back to back on one 16-core batch slot, two rounds of 30 s per point, load average 18 to 40:

| Threads, scope | Wall before | Wall with mask checks | CPU before | CPU with | Peak RSS before | Peak RSS with |
|---|---|---|---|---|---|---|
| 16, `routed` | 0.72, 0.72 s | 0.71, 0.73 s | 9.8 s | 9.8 s | 942, 936 MB | 974, 969 MB |
| 16, `all` | 1.03, 1.01 s | 1.06, 1.07 s | 13.8 s | 14.0 s | 1548, 1453 MB | 1587, 1495 MB |
| 1, `routed` | 9.09, 9.25 s | 9.12, 8.99 s | 9.1 s | 9.0 s | 267, 268 MB | 267, 266 MB |
| 1, `all` | 12.9, 13.2 s | 12.9, 12.9 s | 12.9 s | 12.8 s | 307, 307 MB | 314, 309 MB |

The memory of one thread, and so of the data, is the same; at 16 threads the peak is about 35 MB higher, a difference that one thread does not show. Revisit when: a design with masked layers measures the mask pass.

## Area rules

A polygon needs the largest area of `AREA` and of every `LEF58_AREA` rule that applies to it [@lefdef58nov24, pp. 607 to 608], reported once with that value. One function answers it (`LayerTech::required_area` in `area.rs`). An exception frees a polygon from its rule alone:

| Clause | The rule does not apply when |
| --- | --- |
| `EXCEPTMINWIDTH w` | every slice of the polygon, in both directions, is at least `w` wide |
| `EXCEPTEDGELENGTH e` | an edge is at least `e` long |
| `EXCEPTEDGELENGTH a b` | no edge reaches `a`, or an edge reaches `b` |
| `EXCEPTMINSIZE w l ...` | a `w` by `l` rectangle of one of the pairs fits, in either orientation |
| `EXCEPTSTEP a b` | an edge at least `a` long has a neighbouring edge shorter than `b` |
| `EXCEPTRECTANGLE` | the polygon is a rectangle |

`RECTWIDTH w` rules are for rectangles, by the shorter side. When one holds the side, the rules of the smallest such `w` apply in place of every other rule, `AREA` included, as the reference says.

A `MASK` rule is for the polygons with metal of its mask. Where the masks are not read ([Masks](#masks)), a polygon may be on any of the masks the rules name, so each mask is evaluated with its rules and those without `MASK`, and the largest value counts; the note `DRC0107` names each such layer. The area of a polygon is checked when one of its shapes is in the scope (see **Scope** above), so a via pad that lies wholly inside a small cell pin is checked together with the pin.

The router does not read the exceptions: `Tech::min_area` is the largest value of `AREA` and of every rule, and a polygon of that area breaks none. It can add metal that an exception would not ask for. Pin placement does the same with its own query (`PinTech::min_area`), and so refuses a `size_um` below that value.

## Line end enclosures

A `LEF58_ENCLOSUREWITHEOL` rule of a routing layer asks for more enclosure of a cut on the layer below or above where the metal ends beyond the cut in a line end [@lefdef58nov24, pp. 639 to 642]. One check answers it (`eol_enclosure.rs`, run with the routing layer). A line end is an edge of a polygon between two convex corners, shorter than `eolWidth`. The overhang is measured from the cut to that edge, when a rectangle of the metal holds a part of the cut and ends on the edge. A via pad alone is often a line end on all four sides; lengthened to `eolWidth`, its long sides are none.

The line end spacing is the gap to the nearest metal whose projection overlaps the edge, of any owner, the same polygon and obstructions included, blockages not. Metal that only the corner sees does not count.

| Clause | Reading |
|---|---|
| `ENCLOSURE e EXCEPTLINEENDSPACING s` | `e`, unless the gap is exactly `s` |
| `ENCLOSURESPACING s e` | The `e` of the largest `s` below the gap; none when the gap is above no `s`. With nothing in front the gap is above every `s` |
| `CUTWITHIN w` | Only with another cut, on the layer below or above, on the same polygon, closer than `w` edge to edge |
| `EXCEPTNOCUTINOTHERMETALLENGTH d n` | Not when the metal in front is nearer than `d`, at least `n` long along the direction of the line end, and no cut of it (of the class and side of the rule) is closer than `d` to the cut |
| `CUTCLASS`, `FROMABOVE`, `FROMBELOW` | The rule holds for the cuts of that class and that side |
| `MASK` | The metal that ends beyond the cut is of that mask. Where the masks are not read, all metal (`DRC0108`) |

Each rule is a condition of its own, and one violation per cut gives the largest enclosure asked and the one found. A cut and an edge that are both fixed are not reported.

The reference leaves some points open. The checker takes the stricter reading: only metal directly in front counts for the spacing; `CUTWITHIN` counts a cut of either side; the metal in front of `EXCEPTNOCUTINOTHERMETALLENGTH` is at most `d` away (the reference says that `d` spans the two enclosures and the gap), and when several polygons are at the nearest gap each must be long and without a cut.

**Reach.** The violation is owned by the lower left corner of the cut. The distances from there to the line end, to the metal in front and to the other cuts are part of the halo of the routing layer. The check runs with the routing layer, so an edit of a cut layer on either side checks it again.

## End of line keep-outs

A `LEF58_EOLKEEPOUT` rule extends a window from a line end, in which no other metal, or with `CORNERONLY` no corner of it, may lie [@lefdef58nov24, pp. 647 to 659]. One check answers it (`eol_keepout.rs`), and the router and pin access ask it. The window is open: metal on its boundary is outside. A violation needs a routed part, as for every edge rule.

The clauses limit the line ends and the metal that the rule judges. The reference leaves points open; the last column says how the checker reads them.

| Clause | Reading | Where the reference is open |
|---|---|---|
| `minEolWidth maxEolWidth` | A line end at least the first and below the second | |
| `RIGHTWAYONLY`, `WRONGWAYONLY` | Line ends whose edge runs in the preferred direction, or across it | |
| `EXCEPTWITHIN low high` | Not a neighbour that meets a side band from `low` to `high` | With `CORNERONLY` the neighbour is the wire of the corner, not the corner |
| `EXCEPTFROM FRONTEDGE`, `BACKEDGE` | Not a wire that goes on beyond that edge of the window | |
| `OTHEREOL` | Only a corner of a line end of the neighbour | Without widths: below `eolWidth`, with no lower bound |
| `EXCEPTSAMESIDEMETAL b s f` | Not with a third polygon on the side of the neighbour | A wire that does not lie wholly beyond one end of the edge has no side, so the exception does not hold |
| `EXCEPTNOOPPSIDEMETAL b s f` | Not without metal on the other side | Metal of every polygon counts; the same rule for a wire without a side |
| `EXCEPTLINEENDSPACING s` | Not when the nearest metal in front of a line end of the neighbour at the corner is exactly `s` away | Only a line end below `eolWidth`; the triggering wire alone is not another wire |
| `EXCEPTLINEENDGAP` | Not when the triggering line end, or a line end of the neighbour at the corner, meets `LEF58_LINEENDGAP` | Perfectly aligned is the same position and width across |
| `EOLWITHINCUT w` | Only a line end with a cut of its metal at most `w` behind the edge; with `OTHEREOL` the neighbour too | `w` itself counts |
| `EXCEPTEOLSPACING s` | Only a line end with metal in front, along part of the edge, at most `s` away | |
| `EXACTALIGNED x` | For a facing line end at the same position across, the corners of that edge are not judged by the window; the pair needs a gap of `x` | The exceptions of the rule still hold, for both corners |
| `EXCEPTSAMEMETAL` | Metal of the own polygon is not judged | |

An edge of the neighbour with both corners in the window is one violation, and its corners are not reported again for the edges that meet it; a corner without such an edge is one violation too.

The wire of a corner is every maximal rectangle of its polygon that holds it, and an exception about the wire holds only when it holds for each.

**Not modelled.** Metal of the own polygon of the line end is never judged, with `EXCEPTSAMEMETAL` or without it, so a rule without the clause is weaker than the reference there. `CLASS` (with `OTHERENDEOL`) and `FORWARDGAP` lose the rule, and `EXTRAFORWARDKEEPOUT` its extra window, each with a note of the reader. The mask clauses are read as [Masks](#masks) says; where the masks are not read they are not applied, which is stricter.

**Reach.** The violation is owned by the lower left corner of its marker. What the clauses read (the other side, the metal in front, cuts, the neighbour of the neighbour) lies within a distance of it that is part of the halo and of the reach of an edit of the layer, so a tile or a repair that sees the marker sees it too.

## Spacing between two cut layers

A `LEF58_SPACINGTABLE` of a cut layer with `LAYER secondLayerName` asks for a spacing between its cuts and those of the second layer [@lefdef58nov24, pp. 399 to 406]. The classes of the columns are those of the layer of the table, the classes of the rows those of the second layer, and a class pair of `PRL` or `CENTERTOCENTER` has that order. One query answers it for the checker, the router and pin access (`Tech::cut_layers_hit`).

It is a rule kind of its own (`DRC0023`) and not the cut class spacing (`DRC0017`): it relates shapes of two layers, so an edit of one layer changes violations reported on the other, and its treatment of one net differs.

| Point | Reading |
|---|---|
| Second layer | The cut layer below the layer of the table. The reference asks for the layer "immediately below" |
| First and second spacing | The second when the cuts have a parallel edge overlap greater than 0, or a run length above the `prl` of `PRL` (the `prl` of their class pair when it has one, else the global one). `-` and a class that the table does not list take `DEFAULT`; without it, no spacing |
| `HORIZONTAL`, `VERTICAL` | The run length is measured along x, or along y, only |
| `MAXXY` | When the run length holds, the larger of the two gaps is measured, else the distance |
| `SIDE`, `END` | The edge of a cut that faces the other; cuts that overlap or touch face both ways |
| `CENTERTOCENTER` | The distance between the centres, for its class pairs |
| `ALL` | Every cut of a layer without cut classes |
| Overlap | Cuts of the two layers that overlap or touch are closer than any spacing above 0 |
| One net | A table without `SAMENET` or `SAMEMETAL` asks nothing of the cuts of one net |
| `SAMENET` | Cuts of one net only |
| `SAMEMETAL` | Cuts that one maximal rectangle of the routing layer between the two layers overlaps, both |
| Stack | With `SAMENET` or `SAMEMETAL`, a cut that covers the other is legal at any spacing: aligned cuts of one size, or the smaller inside the larger |
| `NOSTACK` | No stack: cuts of the pairs of the table may not overlap, whatever the spacing |
| `NONZEROENCLOSURE`, `EXCEPTENCLOSURE` | A condition on the metal about the upper cut, below |

On one net the reference says of `LAYER secondLayerName`: "This cut spacing is ignored for same-net." Of a `SAMENET` table it says that "the cuts on two different layers can always be stacked if they are exactly aligned", for cuts of one size, that different sizes are legal "if the smaller cut is completely covered by the bigger cut", and that otherwise "the cuts must have cutSpacing between them". It says nothing about a stack for `SAMEMETAL`; `NOSTACK` "must be specified with either SAMENET or SAMEMETAL", so the checker reads both as allowing a stack without it. A cut of an obstruction takes the net of its metal, as above.

**Clauses on the metal.** Both clauses ask about the cut of the layer of the table, the upper one, and about metal of its net on a routing layer next to it [@lefdef58nov24, p. 403]:

- `NONZEROENCLOSURE`: the spacing "only applies for cut edges with enclosure on the above metal layer of the cuts in the current layer greater than 0 and has parallel run length greater than 0 with the cuts in secondLayerName layer. In other words, the cutSpacing1 should be 0, while cutSpacing2 is the required cut spacing".
- `EXCEPTENCLOSURE e`: the spacing "applies only for the cuts in the current layer with enclosure on the above metal layer on all four sides greater than exceptEnclosure and parallel run length greater than 0 with the cuts in layer secondLayerName. In other words, if the above metal layer of the cuts in the current layer is less than or equal to exceptEnclosure on any cut edges, the inter-layer cut spacing is not applied. If BELOW is specified, the enclosure condition should be checked against the below metal layer."

| Point | Reading |
|---|---|
| Metal | The routing layer above the upper cut layer; with `BELOW`, the one between the two cut layers. Only the metal of the net of the upper cut |
| Overhang of an edge | The farthest that a maximal rectangle which holds the whole cut reaches past the edge; without such a rectangle there is none. So each edge can take its own rectangle |
| The limit | An overhang of exactly 0 (`NONZEROENCLOSURE`) or `e` (`EXCEPTENCLOSURE`) does not apply the spacing |
| Which edge | `NONZEROENCLOSURE`: the edge of the upper cut that faces the other cut; both edges of a direction when the cuts overlap or touch. `EXCEPTENCLOSURE`: all four edges |
| Run length | A parallel run length above 0 in the direction of the gap, also under a `PRL` clause with a negative value. The spacing is then the entry that the `PRL` clause picks |
| `NOSTACK` | Holds whatever the metal: it is no spacing |
| Both clauses | Both conditions hold |

A check of shapes to which a route still adds metal cannot know the overhang, so it takes both clauses as met and reads the run length only: the marks and the own cuts of the router and pin access (`Tech::unknown_enclosure`). That is never looser than the check of the final metal.

A table is not checked, with a `DRC0101` note that names the reason, when its second layer is not the cut layer below, or when it has `CENTERANDEDGE`, `SAMEVIA` or `ALL` on a layer with cut classes (or `SAMEMASK` where the masks are not read). `NOSTACK` without `SAMENET` or `SAMEMETAL` has a note and the spacing of its table holds. `HORIZONTAL`, `VERTICAL` and `MAXXY` are read for `LAYER` tables only; a table of one layer measures both directions and the distance.

**Owner and reach.** The violation is on the upper layer and owned by the lower left corner of its rectangle, so each pair is reported once. The largest spacing of the tables is part of the halo of both cut layers, and a check by layers takes the upper layer with an edit of the lower one (`Tech::cut_partners`) or of the metal next to either, which the clauses read. The metal that decides a clause holds the upper cut, so an edit of it has the cut inside the box of a polygon it changed, within the reach of the edit from the owner. Two fixed cuts are not reported. A library without such a table costs one test per cut layer and region.

## Adjacent cut rules

`SPACING cutSpacing ADJACENTCUTS {2|3|4} WITHIN cutWithin` asks a cut that has that many adjacent cuts for a larger spacing [@lefdef58nov24]. The classic statement and `LEF58_SPACING` are one rule (`sc_drc::adjacent`), with any number of them on a layer. One query answers the checker, the router and pin access: `Tech::adjacent_qualifies` (the cut has enough adjacent cuts and meets the enclosure condition) and `Tech::adjacent_too_close` (the spacing it then asks). Every rule of the layer holds beside its other cut rules, the classic statement beside the property.

Where the text leaves room, the check takes these readings:

| Point | Reading |
|---|---|
| Adjacent | A cut closer than `cutWithin`, Euclidean, edge to edge or centre to centre with `CENTERTOCENTER`, of any net |
| The spacing | The cut with enough adjacent cuts asks `cutSpacing` of every other cut of the rule, adjacent or not; the other cut needs no adjacent cuts |
| `EXCEPTSAMEPGNET` | Two cuts of one power or ground net are neither counted nor asked. The nets are those of the design (`USE POWER`, `USE GROUND` and the supply nets); a caller that knows none takes every net as a signal net, which is stricter |
| `SAMENET` (classic) | Only cuts of the net are counted and asked |
| `CUTCLASS` | The cut is of the class, and so are the counted and asked cuts unless `TO ALL` |
| `ENCLOSURE` | The rule holds when the cut has less than the enclosure on one side along the preferred direction of the metal above or below (of one of them with `ABOVE` or `BELOW`). The overhang is measured as for the cut table clauses; a metal layer the technology does not have is not asked |
| `ANYCUT` | The enclosure of the cut or of any counted cut |
| `EXCEPTSAMEMETAL` | A cut that shares a metal shape with the checked cut is neither counted nor asked; the others count once for each shared metal. The metal is that of the side of the clause, or of either side |
| `METALWIDTH` | The widest metal that holds the cut, on the side that is short, is at most the value |
| `METALMASK` | A side is short only when its metal is of that mask. Where the masks are not read, every mask (`DRC0109`) |
| `PRL` | A cut is adjacent when, along a direction looked at, the run length is above `prl` and the gap across is below `cutWithin`; the spacing is measured the same way. A cut in line with the checked cut in a direction looked at (`HORIZONTAL`: in one row) is neither counted nor asked |

A rule with another clause of `ADJACENTCUTS`, or `CENTERTOCENTER` with `PRL`, is lost at the reader with a note that names it (`LEF0003`), and so is every other form of `LEF58_SPACING` on a cut layer.

**Owner and reach.** The violation is owned by the lower left corner of its rectangle. Two fixed cuts that routed cuts make adjacent are reported between the first cut and a routed adjacent cut, so the router has a via to move. A shape of an obstruction that has not the size of a cut is no cut. The reach of a rule, `cutSpacing`, `cutWithin` and twice the largest cut, is part of the halo of its layer.

## Routing spacing tables

`Tech::spacing` is the one query of the spacing between two shapes of a routing layer. The checker, the detailed router, track assignment and the power grid call it, or its two parts `classic_spacing` and `table_spacing`. A caller asks about one axis of the gap and states what it knows: the widths, the span lengths, the facing edges, the parallel run length and the gap. For a value it does not know, the answer is the largest over every value. The tables are those of `LEF58_SPACINGTABLE` [@lefdef58nov24, pp. 835 to 849]; `Tech::new` compiles them into flat arrays, and a layer without them costs one test.

- **Axis.** Each axis with a gap is read on its own. The run length for a gap along one axis is the overlap of the two shapes along the other, negative when they are apart. A pair apart along both axes is read for both.
- **Span length** is the extent of a shape along the axis of the gap, not its width. The `EXCEPTJOGLENGTH` text calls the wrong way length of a wrong way jog its span length [@lefdef58nov24, pp. 837 to 838].
- **Direction.** A `WRONGDIRECTION` table is for gaps along the `DIRECTION` of the layer. A span length table without it is for the other axis [@lefdef58nov24, p. 839]. For the two forms by width the reference does not say whether a table without it covers the gaps along the direction: it applies to both axes, also beside a `WRONGDIRECTION` table, and the larger value counts. A layer without a direction takes every table on both axes.
- **Combination.** The largest of the classic rules and of every table that applies.
- **Span length table.** Each shape takes the last row its span length exceeds, at the last column the run length exceeds, and the larger entry counts. A shape that exceeds no row asks for nothing, and no exceeded column means no requirement. An entry of 0 removes the requirement of the table from the pair. The rows have no order in spacing, so an unknown span length takes the largest over all rows.
- **`PARALLELRUNLENGTH` and `TWOWIDTHS`** read as the classic tables: the first row and column always apply, and a run length of a row or column of `TWOWIDTHS` must be exceeded. The two widths are taken in both orders. The spacings of a `TWOWIDTHS` table need no order, so an unknown run length takes the largest over every row and column a run length can select.
- **Measure.** A column with a negative run length that is exceeded, with no positive overlap, is measured in the `MAXXY` style: a violation when the gap along the axis is below the spacing. A span length table measures every column so when the overlap is not positive. Otherwise the distance between the shapes counts, as for the classic rules. The search for pairs and the halo cover the longest negative run length, also beyond the largest spacing.
- **`EXCEPTEOL`.** The table does not apply where the facing edge of either shape is an end of line edge of its polygon, between two convex corners and shorter than the value. A row of a span length table with `NOEXCEPTEOL` still applies, and one with `EOLSPACING` asks for that spacing.
- **Allowances** relax their own table only. `SPACINGTOMINSPAN` lowers the threshold. `EXACTSPACING`, `EXACTSELFSPACING`, `EXACTSPANLENGTHSPACING` and `EXCEPTWITHIN` (when both values are below the spacing) depend on the gap, so the query applies them only when the caller gives it, as the checker does.

**Decision: stricter where the reference is silent.** Besides the direction rule above, the edge length condition of the two `PARALLELRUNLENGTH` directions [@lefdef58nov24, p. 849] is not implemented: it takes the first column, and spacings do not decrease along a row, so ignoring it asks for no less. The reference checker has no check of these tables to compare with. Revisit when: a library's own checker or a reference result shows a pair that is legal and reported.

A table with `SAMEMASK` or `MASK` applies to the pairs of shapes that meet its clause ([Masks](#masks)); a query with an unknown mask leaves it out, and a technology that ignores masks does not check it.

**Decision: the worst cases of a span length table are computed once, and the facing edges are looked up only for a pair that is too close.** A query with an unknown span length reads them from `Tables`, per `EXCEPTEOL`, column and row of the known shape, and does not go over the rows; the answers are the same (`the_query_reads_the_tables_as_a_naive_reading_does`). The checker first asks with unknown edges, which ask for no less, and then looks up the edge at the point of a side nearest to the other shape, which keeps the query inside the local engine of its window.

Evidence: `route.global` and `route.detailed` on ibex (`ibex.minimal` of the pulp corpus, ASAP7, 14.5k instances), with invented tables on every routing layer: two `DIRECTIONALSPANLENGTH` tables of 8 rows by 6 columns with `EXCEPTEOL` and allowances and one `PARALLELRUNLENGTH` table of 6 by 6, every spacing at most 0.7 of the smallest classic spacing of its layer, so the routes are the same with and without them (the DEF is byte-identical). 192-core host, load average 20 to 68, CPU seconds, each 16-thread figure the mean of two runs back to back:

| Run | Without tables | With tables, rows gone over and edges looked up for every pair | With tables |
|---|---|---|---|
| 16 threads, 4 repair iterations: CPU | 2040 | 2594 | 2037 |
| 16 threads, 4 repair iterations: wall | 158 s | 199 s | 157 s |
| 1 thread, row 0: CPU | 393 | 520 | 396 |
| Peak RSS, 16 threads | 3.4 GB | 3.3 GB | 3.3 GB |

The table evaluation is 0.14 % of the samples of a 1-thread run (0.9 % before). The rest of the earlier cost was check windows built again because the edge lookup along a long side left the local engine. What would change it: a router that knows more of a pair than it does now, or tables with far more rows.

## Geometry

Touching shapes of one owner on one layer form a polygon. Its rectangles go on a grid compressed to their own coordinates, counted by a two-dimensional difference array, which gives the exact area, the maximal rectangles (stack over the column heights), the slices and the boundary with convex and concave corners, at `O(cells + rectangles)`. A polygon of more than 2^22 cells is checked as its rectangles and gives the warning `DRC0102`.

The maximal rectangles are what the spacing checks compare, as in the reference checker: the width of a shape is the width of its maximal rectangle.

## Survey

| Source | Method | Taken | Left |
|---|---|---|---|
| Corner stitching [@ousterhout84] | Every tile, empty space too, links its four neighbours per plane; neighbour walks and stretching in local time | The idea that a check should cost what is near it | Empty tiles at about three times the memory of the simplest structure, by its own measurement, and a structure that every edit writes while parallel windows read it |
| TritonRoute and its checker [@tritonroute21; @openroad-drt-gc] | Region workers on a fixed grid of GCells, a bloated box per worker, polygons by Boost, maximal rectangles, an R-tree per worker | The measures and the marker rectangles; the short, spacing and shape rule conditions | Workers that see only the shapes in their box: polygons get cut, see below |
| X-Check [@xcheck22] | Parallel sweep line per layer and per tile on a GPU; 45 and 61 times KLayout's eight threads on space and enclosure, 1.09 on width. It names the merge as the new bottleneck | The sweep over sorted rectangles inside a window | The GPU: no published detailed router uses one, and the merge is the serial part here too |
| OpenDRC [@opendrc23] | Layer-wise bounding volume hierarchy, rows from merging intervals of cell boxes, sweep with an interval tree | Partitions from the layout, not from a fixed grid | The hierarchy: a routed design is flat for this purpose |
| k-d tree [@bentley75] | Cut at the median along one axis | Cost median cuts on a grid | |
| ISPD 2018 contest [@ispd18dr] | Rule definitions for end of line, cut and table spacing | A reading of the rules | |

| Crate | Version, date | Fit | Decision |
|---|---|---|---|
| `rstar` [@rstar-013] | 0.13.0 in the repository, 0.14.0 of November 2026 | R*-tree [@rstar90], MIT or Apache-2.0, integer points. `bulk_load` runs on one thread and takes one tree per layer | Not used: a build on one thread over all the shapes is a serial part that grows with the design |
| `i_overlay` [@i-overlay] | 9.1.0, October 2026 | MIT or Apache-2.0, general polygon booleans on integers | Not used: the shapes are Manhattan, and the grid gives area, rectangles and corners from one pass |
| `geo` [@geo-crate] | 0.33.1, April 2026 | `f64` coordinates | Not used: integer rules must stay exact |

**Decision: a compressed bin index, no tree.** The index is a counting sort of (bin, item) entries into a compressed layout: one `u64` offset per bin and one `u32` item number per entry, 4 bytes, ascending within a bin. A query reads one run of entries per bin row. It holds 4 bytes per entry and 8 bytes per bin, empty bins included; the bins of a layer follow its item count, not the area. The build counts the entries per bin, scans the counts, places each item at a cursor of its bins and sorts each bin, in parallel tasks; its arrays take at most 8 bytes per entry and 16 bytes per bin at once, and the layout is the same at any thread count (`the_index_is_the_same_at_any_thread_count`). The engine build writes its polygons and index items into lists sized beforehand (groups of shapes first, then the polygons into slots), so it copies or joins no whole-design list. Items of later edits sit in one flat list of links with a list head per bin (4 bytes per bin, made at the first edit) that a query reads for its bins only, until `Engine::compact`;  Evidence: ibex.full on sky130 (19.6 M fixed shapes, 5 colours, 16 threads, first pass of `route.detailed` from the stored global route): the build peak is 10.1 GB against 17.6 GB with the sorted list of 16-byte (key, item) pairs, and the step peak, set by the final check engine, is 16.7 GB against 29.5 GB; the DEF checkpoint and the violation count (1 514 947) are identical, and so are those of ibex.minimal at one thread. Run time is unchanged (95.6 s against 104.0 s wall, 1093 s against 1152 s CPU, load average 12 to 13, host shared). Revisit when: the items themselves (36 bytes each, about a third of the index) are the largest part of the engine, or a router profile shows the list of added items costing more than a rebuild.

**Decision: the index query allocates nothing.** `Index::visit` pushes the numbers of the items that meet the query, repeats from items in several bins included, into a scratch list, sorts and dedups that list, so the order stays built items by item, then added items by item, and calls a visitor that may stop the walk. The list is bounded by the entries of the bins one query touches, not by the design (no stamp array per item, so no memory that grows with the design and the threads). `Index::visit_with` takes a caller-owned `Scratch`; `Index::visit` keeps one per thread, taken out while the query runs, so a query inside a visitor (the edge rules call `maxrects` and `edges_in`) starts from an empty scratch and never zeroes or copies anything the size of the index. The added items sit in a flat list of links with one list head per bin. `Engine::for_maxrects`, `for_shapes` and `for_edges` read through it. The lists the checks build on top (`mrs`, the clipped rectangles of `fixed_area`) and the wrappers `maxrects`, `shapes_in`, `edges_in` and `Index::query` still allocate one list per call; a fixed area of one rectangle builds no polygon. Evidence, sky130 ibex.minimal placed by `bench corpus pnr`, `route.detailed` with `route.detailed.iterations=4` (measured at commit `484dba0f07` with a bench command that has since been removed), base and change back to back, the DEF digest (6f54b150ebb8) identical in all four runs, host shared and heavily loaded:

| threads | tree | wall s | CPU s | peak RSS MiB | efficiency | load average at end |
|---|---|---|---|---|---|---|
| 16 | main | 565.0 | 988.9 | 3383 | 0.17 | 206 |
| 16 | change | 533.4 | 844.5 | 3117 | 0.17 | 149 |
| 1 | main | 707.8 | 658.5 | 2064 | 1.00 | 123 |
| 1 | change | 608.1 | 530.5 | 1801 | 1.00 | 17 |

The load differs between runs (the last pair ran at 123 and 17), so read the peak memory (no rise at 16 threads) and the order of the numbers, not the ratio. The check alone (`route.check` on the routed DEF, 340 860 violations, list unchanged) takes 8.2 s user at 1 thread on main and 5.7 s with the change, and 8.2 s and 9.3 s at 8 threads (load average 30, so the 8-thread pair shows no gain). `a_visit_with_a_reused_scratch_equals_the_brute_scan_across_indexes` and the query tests in `tests/it/index.rs` compare the visit with a brute-force scan including order; dropping either dedup fails them. Revisit when: a profile shows the sort of the short list above the bin walk.

**Decision: one bin grid per layer.** A layer takes about eight of its own items per bin, and a bin no smaller than the rule distance of that layer. Evidence: with one grid floored at twice the largest rule distance of any layer, the top layers of ASAP7 set the bin of the dense `M1`, and on the power grid DEF below (138 585 shapes) the check took 14.9 s at one thread, 2.0 s at 8, with `Index::query` the top of the profile at 47 to 63 percent. With a grid per layer the same check takes 0.24 s at one thread and 0.033 s at 8, and the list does not change. On the routed Ibex the check goes from 0.20 s to 0.14 s at 8 threads. Revisit when: a layer's items are so uneven that one bin side no longer fits it.

## Windows

A full check cuts the area into windows and runs `Engine::check_region` on each. Every violation has one owning point, so the windows report it once whatever their shape: the lower left corner of the rectangle of a pair rule, the anchor of a polygon for its shape rules, the lower left corner of the marker for an edge rule (end of line, keep-out, corner spacing), the corner of a cut for its enclosure. A window reads up to the largest rule distance beyond its edge, and for an edge rule it looks at the edges within the reach of the rule of its edge (`Tech::edge_reach`), because a line end or a corner can be at the far end of a long edge. The owning point lies within the reach of an edit (`Tech::edit_reach`: the halo, and for a line end its length on top) of whatever can change the violation (the list per rule is on `owns` in `check.rs`), which is what the incremental check of the repair relies on. Results join in window order and sort into a canonical order, so the list is the same at any thread count and for any set of windows. An incremental check is `Engine::edit`, which rebuilds only the polygons the edit touches, followed by `check_region` on the changed region grown by the reach of an edit; the tests compare it with a new build.

The serial parts are the split of the cost grid (at most 256 by 256 cells, a fixed size), the list of tasks and one move per polygon when the tasks join. Peak memory of `check_windows` is the engine plus threads times the items of the largest window; a check of a whole design does not build one engine, see below.

**Decision: windows by cost, on a grid of quantiles.** The cost is one per maximal rectangle at its corner plus the size of a polygon's geometry at its anchor, since its shape rules run there. The grid lines are quantiles of the polygon anchors, so the cells are small where shapes are dense, and a k-d split cuts at the cost median down to 1/1024 of the total. Evidence, on the routed Ibex of the table below at 8 threads, under a load average of about 50 from other jobs on the same 28-core host:

| Design | Windows | Check efficiency | Check wall | One thread share of the check | Whole run efficiency | One thread share of the run |
|---|---|---|---|---|---|---|
| Ibex, adaptive | 1531 | 1.00 | 0.20 s | 0.00 | 0.82 | 0.18 |
| Ibex, uniform | 1600 | 1.00 | 0.20 s | 0.00 | 0.79 | 0.23 |
| Ibex and one far wire, adaptive | 1530 | 1.00 | 0.42 s | 0.00 | 0.86 | 0.15 |
| Ibex and one far wire, uniform | 1600 | 0.87 | 0.57 s | 0.05 | 0.71 | 0.15 |

Efficiency is CPU over wall times threads; the share is of samples of the running threads, one per millisecond. The far wire (`--far`, 100 mm past the die) leaves the shapes in a corner of the area, as a design with a large empty region does. On the even Ibex the two tie, and uniform pays nothing for its windows; adaptive holds up when the density is not even, and costs 0.04 s of parallel work per run for its grid. Revisit when: a measured design shows adaptive losing, or the far case stops mattering for a design of many macros.

## Edit of several places

`Engine::edit_rects` is `edit` with the changed region as the list of its rectangles (the removed and added shapes, the boxes of the old and new polygons). One call for the edits of several places gives the shapes and their numbers (the new shapes in the order of `add`) and the polygons of the calls one after the other; only the polygon numbers may differ. A router that edits one colour of windows at once checks again only the regions near a rectangle, not those between the windows (`one_edit_of_several_places_equals_the_edits_one_after_the_other`: every violation that the edit changes lies in a rectangle grown by the reach of an edit, `Tech::max_edit_reach`, and a rectangle is smaller than the hull).

## Check by tiles

`check_tiled` is the full check of a design (`route.check` and the last step of `route.detailed`). It builds no engine of every shape. A shape store (`Store`) holds the shapes (32 bytes each), the polygon of each shape (4 bytes: its least shape, so the number does not depend on any order), the shapes of the polygons with more than one shape (8 bytes per such shape, sorted) and a bin index of the shapes (the compressed bins of the region index, 4 bytes per entry). It holds no polygon geometry; the split is the two-level structure of Dr. CU [@drcu20], a store for the layout and a local structure per unit of work. Touching shapes of one owner and layer (on a cut layer, equal rectangles) are found per bin in parallel and joined by a lock-free union-find that links the larger root under the smaller one, so the polygons are those of the engine at any thread count and with no serial union.

The windows are cut by shape count with the same k-d split of a grid of quantiles as above, to about 2^17 shapes each (at least 64 windows), so the memory of a window does not grow with the design. Per window the store gathers the shapes of every polygon that has a shape within two halos of the window, whole, and builds a local engine of them, its index over the window and its halo and not over the box of its shapes. The violations whose owning point lies in the window are the result of the window. Whole polygons keep the area and shape rules exact, because a polygon's rectangles, slices and loops are those of the whole polygon; the window's reach keeps the pair and edge rules exact. Polygon numbers of the local engine keep the order of those of one engine, and no rule reads that order.

A rule can read further than a halo: the marker of two long parallel wires is as long as their run, and the checks around it look at the polygons of the same owner there. The local engine records every query beyond the region it was built for. The polygons that have a shape in those rectangles are added (an edit of the engine, which builds only them) and the window is checked again, until no query escapes. So the result is exact whatever the halo, which only decides how often a window is extended: 95 of 281 windows on the design below.

The store takes edits (`Store::edit_rects`: remove shapes, add shapes) for the router, so the repair of `route.detailed` holds the store and no engine of every shape. An edit makes again the polygons that lose a shape or that a new shape joins, from their live shapes and the new ones, and no others: the polygon of a shape stays its least shape, the new shapes are numbered after every number so far, and the members of the rebuilt polygons and the bins of the new shapes are kept beside the built arrays, so an edit costs the polygons it touches. It returns the rectangles it changed (the shapes, the boxes of the polygons dissolved and of the polygons made), which the caller grows by the reach of an edit (`Tech::max_edit_reach`) to find the windows to check again; a removed shape stays in the arrays, dead, until `Store::rebuild` numbers the live shapes again (when the dead are as many as the live, or the added bin entries are half the built ones). The router keeps its violations per check window and checks again only the windows an edit touched, each from a local engine of the whole polygons around it, so a window costs what is near it. Tests: `an_edited_store_checks_like_an_engine_of_the_live_shapes`, `the_polygons_of_an_edited_store_are_those_of_a_new_build`, `the_rectangles_of_an_edit_cover_every_violation_it_changes`.

The serial parts are the split of the window grid (at most 256 by 256 cells), the merge of the violations and the edits of the store, all small beside the shapes (an edit is sized by the polygons it touches). Memory is the store plus the local engines in flight, about threads times the largest window (about 540 bytes per shape of the window and its polygons). A polygon that spans the die, such as a supply ring joined to the stripes of one layer, is gathered whole into every window it touches: its work grows faster than the design, and the memory of those windows grows with it. The bound of threads times a window of about 2^17 shapes holds while polygons are small beside a window. Tests compare it with one engine on random layouts with long polygons across windows, at 1, 2 and 8 threads and for several window sets, and count the violations on window edges once (`the_tiled_check_equals_the_check_of_one_engine_at_any_thread_count`, `a_violation_on_a_window_edge_counts_once`).

**Decision: tiles of whole polygons, with a recorded reach.** Evidence, on the routed `ibex.full` of the sky130 corpus (30.7 M shapes, 11.4 M polygons, 1.49 M violations), 16 threads, load average 25 to 70 from other jobs on the host, `route.check` and `route.detailed` (first pass, `iterations = 0`) back to back with the check of one engine:

| Run | Peak RSS | Check wall | Check CPU | Check efficiency | One thread share of the check |
|---|---|---|---|---|---|
| `route.check`, one engine | 20.1 GB | 17.7 s | 123 s | 0.44 | 0.49 |
| `route.check`, tiles | 7.7 GB | 15.3 s | 166 s | 0.68 | 0.07 |
| `route.detailed`, one engine | 17.6 GB | 15.7 s | 113 s | 0.45 | 0.48 |
| `route.detailed`, tiles | 11.3 GB | 14.2 s | 182 s | 0.80 | 0.08 |

The violation list is byte-identical to that of one engine in both commands, and so is the routed DEF. The peak of `route.detailed` with tiles is its first pass (11.5 GB); the check phase peaks at 7.7 GB. The local engines built hold 42.0 M shapes for 30.7 M, 1.37 times, which with the extensions is 1.3 to 1.5 times the CPU of one engine; the wall time falls because the windows are all busy to the end, where the build of one engine runs on a few threads. Window size, same inputs: 1523 windows of 20 000 shapes (a window set cut at 1/1024 of the total) cost 209 s and 19.1 s, 381 windows 186 s and 15.4 s, 193 windows 178 s and 14.3 s. A local index over the box of its shapes instead of the window cost 411 s, because a long polygon stretches the box and the bins grow.

Revisit when: a design of many macros or long polygons (every window along a rail builds it) makes the duplicate work larger than the memory it saves, or the escapes grow with the layout.

## Gate

`cargo xtask bench drc-compare` runs both checkers on one DEF and one set of LEF files, and matches violations by rule kind, layer and exact rectangle. `--inject N` first adds `N` shapes by text from a seeded stream: wires of another net beside a wire, patches of odd sizes, vias of another net beside a via. OpenROAD is at the commit of `nix/openroad-rev.nix`, its run `drt::check_drc` at 8 threads tile by tile (its report holds 10000 markers per type; a tile at the cap is cut into four and checked again, and a marker counts in the tile that holds its lower-left corner, so none is lost to the cap or counted twice), its check time the sum of the check runs less one read run for each. A marker that ours does not report is checked once more by the reference with `-box` set to the marker's own rectangle (250 markers per run, at most 5000). Its workers load pin rectangles by intersection with their box and routed vias whole, so a worker edge through a pin can show a via pad next to a cut-off pin rectangle and flag a same-net spacing that the merged polygon does not have. The box of a marker with zero width or height is one unit thicker on that axis, because the reference takes a box of zero area for the whole die. A marker that does not come back is a worker-edge artifact of the reference: the table counts only the confirmed markers, and the run prints both numbers and writes the artifacts to `artifacts.tsv` and `summary.json`.

| Design | Shapes | Injected | Kind | Matched | Ours only | Theirs only |
|---|---|---|---|---|---|---|
| sky130 fixture, routed | 3 201 | 0 | | 0 | 0 | 0 |
| sky130 fixture, seeds 1 to 3 | | 300 each | Short | 1 654 | 0 | 0 |
| | | | Cut short | 138 | 0 | 0 |
| | | | Metal spacing | 1 653 | 0 | 0 |
| | | | Cut spacing | 325 | 0 | 0 |
| | | | Minimum area | 734 | 0 | 0 |
| | | | Minimum width | 162 | 0 | 0 |
| | | | Non-sufficient metal | 3 | 0 | 0 |
| ASAP7 fixture, routed | 5 595 | 0 | | 0 | 0 | 0 |
| ASAP7 fixture, seed 1 | | 300 | Short | 380 | 0 | 0 |
| | | | Cut short | 47 | 0 | 0 |
| | | | Metal spacing | 425 | 0 | 0 |
| | | | Cut spacing | 107 | 0 | 0 |
| | | | Minimum area | 225 | 0 | 0 |
| | | | Minimum width | 59 | 0 | 0 |
| | | | Non-sufficient metal | 1 | 0 | 0 |
| | | | `LEF58` end of line | 19 | 0 | 0 |
| | | | End-of-line keep-out | 710 | 0 | 0 |
| | | | Corner spacing | 24 | 0 | 17 |
| | | | Rect only | 159 | 0 | 0 |
| | | | Cut class spacing | 4 | 0 | 0 |
| ASAP7 fixture, seed 2 | | 1 500 | Corner spacing | 420 | 0 | 264 |
| | | | The 11 other kinds | 21 901 | 0 | 0 |
| ASAP7 fixture, seed 3 | | 1 500 | Corner spacing | 420 | 0 | 244 |
| | | | Cut class enclosure | 0 | 0 | 4 |
| | | | The 11 other kinds | 22 178 | 0 | 0 |
| ASAP7 fixture, seed 4 | | 1 500 | Corner spacing | 429 | 0 | 281 |
| | | | The 11 other kinds | 21 584 | 0 | 0 |
| ASAP7 power grid of the kit, ibex.minimal, `floorplan.pdn`, written to DEF | 549 744 | 0 | | 0 | 0 | 0 |
| sky130 power grid of the kit, ibex.minimal, same | 79 000 | 0 | | 0 | 0 | 0 |
| Ibex, ORFS routed, sky130 | 1 589 742 | 0 | Non-sufficient metal | 0 | 0 | 7 |
| Same, seed 7 | 1 594 742 | 3 000 | Short | 4 813 | 0 | 5 |
| | | | Cut short | 243 | 0 | 0 |
| | | | Metal spacing | 4 997 | 0 | 0 |
| | | | Cut spacing | 771 | 0 | 0 |
| | | | Minimum area | 2 376 | 0 | 0 |
| | | | Minimum width | 518 | 0 | 1 |
| | | | Non-sufficient metal | 1 | 0 | 7 |

Two differences on the ASAP7 fixture are departures of ours, not worker edges:

- *Corner spacing.* The reference checker applies the first row of a `LEF58_CORNERSPACING` table also to metal that is not wider than the `WIDTH` of that row. The LEF reference applies a row to wider metal only [@lefdef58nov24], and so do we (`DRC0015`). Evidence: with the first `WIDTH` of the tables on `M2` and above raised to 0.020 µm in a copy of the technology LEF, the seed 2 list of the reference stays at 22 819 violations, and ours loses 361 corner violations, which move from matched to theirs only; no other kind changes. The routed fixture with no injected shape has no violation in either checker.
- *Cut class enclosure.* The 4 markers of seed 3 are cuts that the widest rectangle of their metal does not enclose and another one does. The pinned commit of OpenROAD measures the widest rectangle only; later commits (f0c95c851, 09e522b0f) take any, which `DRC0018` follows.

An obstruction cut on the metal of two nets (`DRC0021`, one on each of the seeds 2 to 4) is not checked by the reference and is not in the table.

The theirs-only violations on Ibex come from the reference checker's own windows. Its workers read the shapes in a box 7 GCells wide and bloated, and a shape outside the box is not in the polygon that the worker merges, which makes false necks and false edges in a band along the box edge. The 7 markers of the clean Ibex all lie in one row at `y` near 237 900 DBU, the edge of the worker box from 241 500 DBU. Evidence: the same DEF with only the `GCELLGRID` lines changed to a step of 7500 keeps our 0 and moves the reference checker's list to 13 other places. Ours has no such band since polygons are built before the windows.

| Design, 8 threads | Ours, extract to check | Reference, check | Load average |
|---|---|---|---|
| Ibex | 0.70 s wall, 4.6 s CPU | 3.41 s wall, 20.9 s CPU with the read | 3.3 |
| Ibex, 3 000 shapes added | 0.76 s wall, 4.9 s CPU | 3.32 s wall, 20.8 s CPU with the read | 3.3 |
| ASAP7 power grid, ibex.minimal | 0.40 s wall, 0.85 s CPU | 11.1 s wall, 40.6 s CPU with the read | 96 |
| ASAP7 fixture, seed 3 | 0.020 s wall, 0.11 s CPU | 0.20 s wall, 0.71 s CPU with the read | 3.0 |

Our one-thread run of the same Ibex takes 3.5 s. The reference reads its LEF and DEF in 1 s and ours in 0.5 to 0.9 s, measured apart. Peak resident set of `siliconcraft run` with `lib.load`, `io.read_placed_def` and `route.check` on the routed Ibex is 1147 MiB at 1 thread and 1321 MiB at 8 threads; the reference peaks at 2.6 GiB at 8.

## Power grid

`route.check` on the grid of the kit data (`floorplan.pdn`, plans on the [power grid](/design/floorplan/power-grid/) page), ibex.minimal of the corpus, the kit pin layers, tap cells, before placement:

| Design | Plan | Rails | Straps | Vias | `floorplan.pdn_check` | `wiring` | `all` |
|---|---|---|---|---|---|---|---|
| sky130 | Default plan: `met1` rails, `met4` and `met5` straps | 201 | 40, 39 | 4020 stacks of three, 780 `met4` to `met5` | clean | 0 | 0 |
| ASAP7 | `M1` and `M2` follow pins, `M5` and `M6` straps | 260 on each | 26 on each | 260 along the rails, 3380 stacks of three, 338 `M5` to `M6` | clean | 0 | 0 |

The rules read include the `LEF58` rules of ASAP7. On the written DEF, without the cells and the signal nets, the reference tool agrees: `check_power_grid` with `-floorplanning -dont_require_terminals` finds every net connected, and its checker finds no violation (the gate rows above; it leaves out pairs of fixed shapes, so those rows say less than ours). With the `M1` to `M2` vias out of the DEF, `check_power_grid` fails on both nets with 130 unconnected shapes each, the `M1` rails, so that check does find what is missing. `cargo xtask bench drc-compare --power-grid NET` runs it.

A strap of 12 nm width and 10 nm gap on `M5` gives 14 `DRC0003`, 7 `DRC0004` and 42 `DRC0014`, so the check of the grid does find what is there.

The I/O pins meet the area of their layers ([pin shape](/design/floorplan/floorplan-init/)): no pin has a `DRC0008`. On the placed design of the corpus flow, `all` finds cell shapes only: 1712 `DRC0008` on `M1` pins of ASAP7 cells and 112 `DRC0012` on `li1` of sky130 cells.

## What would change this

- A rule the library gains: a field, a check, a hand-made layout with its fixed version, and a row in the gate.
- A checker result that differs from the reference checker outside its worker bands: a bug in ours until shown otherwise.
- Sign-off decks: rules only they have are checked by the external tool and listed in [verification](/design/routing/verification/).
