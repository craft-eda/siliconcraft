---
title: Routing rule data
description: The layer rules in the library, where their grammar comes from, and the shape that the rule queries and the rule checker both read.
---

## Decision

The library holds every routing rule that the reference checker enforces on the sky130 and ASAP7 technology LEFs, as typed data in `Library.route`: the classic statements of the LEF reference, the `LEF58_*` layer properties that the kits use, `MINSIZE`, `MINIMUMCUT`, the layer antenna rules, the layer thickness, the pin antenna data and the non-default rules. The rule checker (`sc-drc`) and the router read this data in place through `&LayerRules`; there is no second copy of a rule in another form.

## Which rules

The list is the set of rules that the reference router's checker turns into constraints at the pinned commit [@openroad-drt-io-code], compared with the statements of the technology LEFs the flows use.

| Rule | ASAP7 | sky130 | Checker | Library |
| --- | --- | --- | --- | --- |
| `SPACING`, `SPACINGTABLE PARALLELRUNLENGTH`, `AREA`, `MINWIDTH`, `MINSTEP`, `MINENCLOSEDAREA`, cut `SPACING` | yes | yes | yes | `spacing`, `spacing_tables`, ... |
| `LEF58_SPACING` with `ENDOFLINE` (`ENDTOEND`, `PARALLELEDGE`) | 6 layers | no | yes | `eol_spacing` |
| `LEF58_EOLKEEPOUT`, `LEF58_LINEENDGAP` | 7 (keep-out) | no | yes | `eol_keepout`, `line_end_gaps` |
| `LEF58_CORNERSPACING` (convex corner) | 7 | no | yes | `corner_spacing` |
| `LEF58_RIGHTWAYONGRIDONLY`, `LEF58_RECTONLY` | 6 each | no | yes, with `CHECKMASK` the on-track part only | `right_way_on_grid_only`, `rect_only` |
| `LEF58_AREA` | no | no | yes, without `LAYER ... OVERLAP` | `area_rules` |
| `LEF58_ENCLOSUREWITHEOL` | no | no | yes | `eol_enclosures` |
| Cut `LEF58_SPACING` with `ADJACENTCUTS` | no | no | yes | `adjacent_cuts` |
| `LEF58_WIDTHTABLE` | 6 | no | only `ORTHOGONAL` | `width_tables` |
| `LEF58_CUTCLASS`, cut `LEF58_SPACINGTABLE` (`DEFAULT` with cut class table) | 4 cut layers | no | yes | `cut_classes`, `cut_spacing_tables` |
| `LEF58_ENCLOSURE` (`EOL`, `END` `SIDE`, plain) | 4 cut layers | no | yes, with a cut class | `cut_enclosure` |
| Routing `LEF58_SPACINGTABLE` (`PARALLELRUNLENGTH`, `TWOWIDTHS`, `DIRECTIONALSPANLENGTH`) | no | no | yes | `routing_spacing_tables` |
| `MINIMUMCUT` | M8, M9, Pad | no | yes, two cuts or more | `minimum_cut` |
| `LEF58_PITCH` (`FIRSTLASTPITCH`), `MINSIZE`, `LEF58_TYPE` | M2; M2, M3; wells | wells | no | `pitch`, `min_size`, `lef58_type` |
| Antenna (`ANTENNAMODEL`, ratios, PWL tables) | no | every layer | no (antenna checker) | `antenna` |
| `THICKNESS` | no | li1, met1 to met5 | no (side wall area of the antenna check) | `thickness_um` |
| Pin antenna statements (`ANTENNAGATEAREA`, `ANTENNADIFFAREA`, `ANTENNAPARTIAL*AREA`, `ANTENNAMAX*CAR`) | no | every cell pin | no (antenna checker) | `MasterPin::antenna` |
| `NONDEFAULTRULE` | no | no | yes | `RouteRules::non_default_rules` |

The ISPD 2018 sample technology LEF of the reference router's tests uses only classic statements, all of which the library holds. The two synthetic technology LEFs (the 2000 DBU technology with `LEF58_CORNERSPACING` and the 1000 DBU technology without `LEF58_*`; hand-written in `crates/sc-io/testdata/lef/synth/`) read with no lost layer rule: they use only the classic statements, cut `ADJACENTCUTS` spacing and `LEF58_CORNERSPACING` with `EXCEPTEOL`, all held. Their notes are global settings, the property declaration and the pin `SHAPE` of the cells, and the obsolete `TOPOFSTACKONLY` of a via (a keyword without `;`).

A rule the library does not model drops its statement with a "rule lost" note (`LEF0003`) that names the clause: on the two kits this happens for no layer rule. Properties outside the list (`LEF58_MINSTEP`, `LEF58_MINIMUMCUT` and others), the trim layer form of `LEF58_AREA`, and clauses the checker itself skips (`EXCEPTEXACTWIDTH`, `FILLCONCAVECORNER`, `WITHCUT`, ...), are noted the same way.

## Routing spacing tables

The routing layer tables of `LEF58_SPACINGTABLE` are read into their own list, not into `spacing_tables`: the readers of the classic list take a table as one that applies to every shape, which these tables with their clauses do not. The rule query of `sc-drc` reads them ([Rule checker](/design/routing/rule-checker/#routing-spacing-tables)); a table with `SAMEMASK` or `MASK` is not checked, and `DB0041` names its form on each layer that has one. The grammar and the meaning of the fields are those of the references: `PARALLELRUNLENGTH` [@lefdef58nov24, pp. 846 to 849], `TWOWIDTHS` [@lefdef58nov24, pp. 844 to 845] and `DIRECTIONALSPANLENGTH` [@lefdef58nov24, pp. 835 to 839]; the 6.0 edition has the same text on the same pages [@lefdef60nov24, pp. 835 to 849]. A statement ends at its `;`, so one string can hold several tables, and a layer can give the property more than once.

The clauses that the library does not hold, and what losing each does:

| Clause or form | Kept | Effect | Reason |
| --- | --- | --- | --- |
| `DIAGONAL` | table | stricter | The table is for pairs with a diagonal wire [@lefdef58nov24, p. 847]; without the clause it applies to every pair. |
| `EXCEPTJOGLENGTH` (`EDGELENGTH`, `INCLUDELSHAPE`) | table | stricter | The excepted jogs need only the default spacing [@lefdef58nov24, pp. 837 to 838]; without the clause they need the table's. |
| `FILLCONCAVECORNER` | table | weaker | It adds a triangle of metal at concave corners before the check [@lefdef58nov24, p. 844]. |
| `JOGTOJOGSPACING` | no | weaker | A requirement of its own, on jogs beside a wide wire [@lefdef58nov24, pp. 827 to 828]. |
| `PARALLELSPANLENGTH` | no | weaker | A supplement to the spacing by width [@lefdef58nov24, pp. 847 to 848]. |
| `INFLUENCE` | no | weaker | The spacing between perpendicular wires near a wide wire [@lefdef58nov24, p. 593]. |

A cut table with `LAYER` names its second layer by `LayerId`, and `ALL` for a layer without cut classes is the class index `CutClassRef::ALL`. `SAMEMASK` and `MASK` are stored and not interpreted, as are the mask clauses of the keep-out rules, `MASK` of a line end gap condition and `SAMEMASK` of the cut class tables ([Masks and spacing of cell shapes](/design/library-and-delay/cell-shape-masks/)). `EXACTSPANLENGTHSPACING`, `EXACTSPACING`, `EXACTSELFSPACING`, `SPACINGTOMINSPAN` and `EXCEPTWITHIN` only allow more than the table does.

## Where the grammar comes from

The LEF/DEF 5.8 reference of March 2020 defines `LEF58_TYPE`, `LEF58_WIDTHTABLE` and `LEF58_RECTONLY` [@lefdef58, pp. 312, 373, 374]; the 6.0 reference renames them `LEF_CDN_*` [@lefdef60] and the reader takes both names. The November 2024 editions of the two references define more of the properties of the list, each with a syntax and its clauses: `LEF58_EOLKEEPOUT` [@lefdef58nov24, pp. 647 to 651; @lefdef60nov24, pp. 650 to 654], the cut `LEF58_SPACINGTABLE` [@lefdef58nov24, pp. 399 to 406; @lefdef60nov24, pp. 403 to 410] and the cut `LEF58_ENCLOSURE` [@lefdef58nov24, pp. 258 to 261; @lefdef60nov24, pp. 262 to 265]. The reader follows those pages for these three, and for `LEF58_AREA` the pages of its routing layer rule [@lefdef58nov24, pp. 607 to 608; @lefdef60nov24, pp. 610 to 611]. The 5.8 edition has the `FORWARDGAP` clause of the keep-out rule, which the 6.0 edition leaves out ("no longer supported by tools"). For the other properties the grammar is that of the reference router's database parsers at the pinned commit, one file per property [@openroad-odb-lefin-code]: the reader classifies every clause of those grammars (supported, lost with a note, or an error for `ORIENT` of a cut class), and the inventory rows of these clauses are `extra` entries that name the parser file. These behaviours follow the same sources, or their gaps:

- A property string holds rules closed by `;`. For the properties whose parser splits the string itself (`LEF58_SPACING`, `LEF58_EOLKEEPOUT`, `LEF58_WIDTHTABLE`, `LEF58_ENCLOSURE`) the last rule may end at the end of the string; the others need the `;`.
- A property is read only on the layer kinds its parser serves: `ROUTING` for the end of line, keep-out, line end gap, corner, width table, pitch, on-grid, rectangle, area and line end enclosure properties, `CUT` for the cut class, cut table and enclosure properties (`LEF58_SPACINGTABLE` has a grammar for each of the two) (`lefinReader::layer`). On a layer of another kind the property is not applied and the note says which case it is (`LEF0003`). The November 2024 references define `LEF58_SPACING` for the implant, masterslice and overlap layers, `LEF58_CORNERSPACING` for implant layers, `LEF58_AREA` for implant, masterslice and overlap layers, and `LEF58_RECTONLY` and `LEF58_ENCLOSURE` for masterslice and overlap layers, each with its own grammar [@lefdef58nov24, pp. 456, 477, 478; @lefdef60nov24, pp. 460, 481, 482]; there the note says that the reference defines the property and the reader does not model it. A property that the references do not define for the kind (the keep-out rule on a cut layer, a cut class on a routing layer) has the other note.
- In a cut table with a `LAYER` clause the columns and the first class of each `class1 TO class2` pair are classes of the layer of the table, and the rows and the second class are classes of the second layer. This is the order in which the checker of the reference router reads them (the first column against the first row, `io.cpp`). A class or a layer that the file defines later is found when the file is read to its end; one that is never defined is an error. The class `ALL` stands for every class of a layer that has none [@lefdef58nov24, p. 400]; the library has no such class, so a table that names it is lost with a note.
- `PRL USEDEFAULT` in a cut table takes the run length 0: the reference says that the default condition applies to the class pairs without a `ccPrl` [@lefdef58nov24, p. 406], and that the second spacing of an entry applies when the cuts have a parallel edge overlap greater than 0 [@lefdef58nov24, p. 402], which is a run length of 0. The reader stores 0 and notes it (`LEF0015`). A `HORIZONTAL` or `VERTICAL` after the `ccPrl` of one pair [@lefdef58nov24, p. 400] is lost with a note: the table is kept and is stricter, because the run length of that pair is then also measured in the other direction.
- A clause that only narrows where a rule applies is lost with a note while the rule is kept, and the note says that the rule is then stricter than the reference. A clause that widens it is lost with a note that says the rule is weaker. A clause whose effect has no one direction, or that joins rules (`CLASS`), drops the rule with a note, because the kept rule would flag layouts that the reference accepts and miss others. In the keep-out rule `EXTRAFORWARDKEEPOUT` is the second kind and `CLASS`, `OTHERENDEOL` and `FORWARDGAP` are the third [@lefdef58nov24, pp. 648 to 651]; every other clause is kept and [checked](/design/routing/rule-checker/#end-of-line-keep-outs). `HOLLOW` of a cut enclosure [@lefdef58nov24, p. 261] is the first kind.
- A length of a `LEF58_*` rule that is not a whole number of DBU is rounded to the nearest DBU, halves away from zero, with one note per layer (`LB0084`). The classic statements keep their own rules (the exact floor and ceiling of table thresholds, `LB0002` otherwise). The bounds of the routing spacing tables follow the classic thresholds instead: a strict "greater than" bound stored as the nearest DBU would let a shape miss its row (90.5 stored as 91 excludes 91), so they take the floor, and the "less than" and "at least" bounds the ceiling, both without a note; only their values compared for equality are rounded. ASAP7 writes twelve property lengths off its 1000 DBU grid, such as `EOLKEEPOUT 0.01825` (18) and the keep-out `EXTENSION 0.0125` (13); rounding them as the reference does keeps the checker in agreement with it.

Published defaults: an antenna statement before any `ANTENNAMODEL` of its layer belongs to `OXIDE1`, the default "for a new LAYER statement", and a statement given twice for one model keeps the last value [@lefdef60, p. 340]; the first case is a note (`LEF0011`). The same holds for a pin: a gate area or a cumulative ratio before any `ANTENNAMODEL` of the pin belongs to `OXIDE1`, the default "for a new PIN statement" [@lefdef60, p. 66] (`LEF0012`). The partial areas and the diffusion area of a pin do not depend on the oxide model [@lefdef60, p. 66], so they are kept once per pin, and the gate area and the three cumulative ratios per model. Pin areas stay in square microns like the layer areas; `THICKNESS` stays in microns, because the side wall area is a perimeter times it and the product is in square microns. A cut table entry `-` is stored as no value (`None`); the table's `DEFAULT` applies to it, as in the parser, and with no `DEFAULT` it has no spacing.

## Shape for queries and checks

The checker has two faces: cheap queries during the router's search (the spacing for a width and run length, the end-of-line spacing, the cut spacing of two cut classes, the enclosure of a via) and full checks over shapes. Both read the same `LayerRules` of `Arc<Library>`:

- Every reference is resolved when the library is built: layers are `LayerId`, and a cut class is its index in the layer's `cut_classes`, so a query never compares names.
- A cut class spacing table is dense and row major: `rows.len() * cols.len()` entries, read with `CutSpacingTable::entry(row, col)`.
- Routing spacing tables have the sizes of their forms, ascending run lengths, widths and span lengths, and, but for `TWOWIDTHS`, spacings that do not decrease along a row. The reference asks for the same order along the rows and down the columns of a `TWOWIDTHS` table [@lefdef58nov24, p. 595]; technology files in use break it, and the lookup of the reference (the last row and column whose width and run length are exceeded) does not need it, so the reader keeps such a table as written and warns (`LEF0017`). A query must not assume the order. A `PARALLELRUNLENGTH` table has no checked order down a column, because the lookup needs none and the reference does not clearly ask for one: a query must not assume it.
- Width tables and corner spacing rows are ascending, so a query finds its row by a binary search or a scan from the front.
- `Library::validate` checks these shapes (class indices in range, unique class names, table sizes, ascending rows, one antenna entry per oxide model, non-empty antenna tables), so a reader of the data does not check them again.

Lengths are DBU (`i32`) like every other length of the library; the classic and the property rules use one type. Rule semantics (which spacing applies to a pair of shapes) live in `sc-drc`, not in the data types. `unhonoured_rule_warnings` names every stored layer rule that the router and the checker do not use yet (`DB0038` for the classic statements, `DB0041` for the rules on this page); a rule leaves the list when the checker uses it.

## Evidence

- The ASAP7 technology LEF (`asap7_tech_1x_201209.lef`, the kit's and the flow's copy, which differ only in six implant layers) reads with three notes, all global settings (`CLEARANCEMEASURE`, `USEMINSPACING`, `PROPERTYDEFINITIONS`); the sky130 technology LEF reads with notes for the current density rules, `USEMINSPACING`, `PROPERTYDEFINITIONS` and `LEF0011` for the cut layers whose antenna ratio comes before `ANTENNAMODEL` (`tests/it/tech_rules.rs` of `sc-lef`).
- The sky130 cell LEF files carry a gate area on every input pin and a diffusion area on output pins, without `ANTENNAMODEL`; they read with one folded note, `LEF0012` (`tests/it/tech_rules.rs` of `sc-lef`, `tests/it/sky130.rs` of `sc-libbuild`). The sky130 technology LEF gives `THICKNESS` on `li1` and the five metals (0.1, 0.35, 0.35, 0.8, 0.8, 1.2 um).
- The library build of ASAP7 stores the rules in DBU with the rounding above (`tests/it/asap7.rs` of `sc-libbuild`).
- The reference router's own test LEFs with `LEF58_*` rules (`gscl45nm.lef`, the gf180 technology LEF) read without an error; their unsupported properties and clauses are noted.

## What would change it

- A kit that uses a property or clause outside the list adds it here and to the reader.
- A published grammar for a property replaces the parser as the source and may change a clause's classification.
- A checker that needs a precomputed index (for example spacing by width as a lookup table) builds it from this data once per library, beside it, not instead of it.
