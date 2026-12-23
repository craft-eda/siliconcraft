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
| `LEF58_EOLKEEPOUT` | 7 | no | yes | `eol_keepout` |
| `LEF58_CORNERSPACING` (convex corner) | 7 | no | yes | `corner_spacing` |
| `LEF58_RIGHTWAYONGRIDONLY`, `LEF58_RECTONLY` | 6 each | no | yes, with `CHECKMASK` the on-track part only | `right_way_on_grid_only`, `rect_only` |
| `LEF58_WIDTHTABLE` | 6 | no | only `ORTHOGONAL` | `width_tables` |
| `LEF58_CUTCLASS`, cut `LEF58_SPACINGTABLE` (`DEFAULT` with cut class table) | 4 cut layers | no | yes | `cut_classes`, `cut_spacing_tables` |
| `LEF58_ENCLOSURE` (`EOL`, `END` `SIDE`, plain) | 4 cut layers | no | yes, with a cut class | `cut_enclosure` |
| `MINIMUMCUT` | M8, M9, Pad | no | yes, two cuts or more | `minimum_cut` |
| `LEF58_PITCH` (`FIRSTLASTPITCH`), `MINSIZE`, `LEF58_TYPE` | M2; M2, M3; wells | wells | no | `pitch`, `min_size`, `lef58_type` |
| Antenna (`ANTENNAMODEL`, ratios, PWL tables) | no | every layer | no (antenna checker) | `antenna` |
| `THICKNESS` | no | li1, met1 to met5 | no (side wall area of the antenna check) | `thickness_um` |
| Pin antenna statements (`ANTENNAGATEAREA`, `ANTENNADIFFAREA`, `ANTENNAPARTIAL*AREA`, `ANTENNAMAX*CAR`) | no | every cell pin | no (antenna checker) | `MasterPin::antenna` |
| `NONDEFAULTRULE` | no | no | yes | `RouteRules::non_default_rules` |

The ISPD 2018 sample technology LEF of the reference router's tests uses only classic statements, all of which the library holds. The two synthetic technology LEFs (the 2000 DBU technology with `LEF58_CORNERSPACING` and the 1000 DBU technology without `LEF58_*`; hand-written in `crates/sc-io/testdata/lef/synth/`) read with no lost layer rule: they use only the classic statements, cut `ADJACENTCUTS` spacing and `LEF58_CORNERSPACING` with `EXCEPTEOL`, all held. Their notes are global settings, the property declaration and the pin `SHAPE` of the cells, and the obsolete `TOPOFSTACKONLY` of a via (a keyword without `;`).

A rule the library does not model drops its statement with a "rule lost" note (`LEF0003`) that names the clause: on the two kits this happens for no layer rule. Properties outside the list (routing-layer `LEF58_SPACINGTABLE`, `LEF58_MINSTEP`, `LEF58_AREA` and others), and clauses the checker itself skips (`EXCEPTEXACTWIDTH`, `FILLCONCAVECORNER`, `WITHCUT`, `SAMEMASK` of a cut table, ...), are noted the same way.

## Where the grammar comes from

The LEF/DEF 5.8 reference defines `LEF58_TYPE`, `LEF58_WIDTHTABLE` and `LEF58_RECTONLY` [@lefdef58, pp. 312, 373, 374]; the 6.0 reference renames them `LEF_CDN_*` [@lefdef60] and the reader takes both names. The other properties of the list are in neither reference. Their grammar is that of the reference router's database parsers at the pinned commit, one file per property [@openroad-odb-lefin-code]: the reader classifies every clause of those grammars (supported, lost with a note, or an error for `ORIENT` of a cut class), and the inventory rows of these clauses are `extra` entries that name the parser file. These behaviours follow the same source, or its gaps:

- A property string holds rules closed by `;`. For the properties whose parser splits the string itself (`LEF58_SPACING`, `LEF58_EOLKEEPOUT`, `LEF58_WIDTHTABLE`, `LEF58_ENCLOSURE`) the last rule may end at the end of the string; the others need the `;`.
- A property is read only on the layer kinds its parser serves: `ROUTING` for the end of line, keep-out, corner, width table, pitch, on-grid and rectangle properties, `CUT` for the cut class, cut table and enclosure properties (`lefinReader::layer`). On a layer of another kind the property is not applied; it is one note with a count (`LEF0003`).
- In a cut table with a `LAYER` clause the columns and the first class of each `class1 TO class2` pair are classes of the layer of the table, and the rows and the second class are classes of the second layer. This is the order in which the checker of the reference router reads them (the first column against the first row, `io.cpp`). A class or a layer that the file defines later is found when the file is read to its end; one that is never defined is an error.
- Two forms that technology LEF files write are in no published source: `PRL USEDEFAULT` in a cut table and a keep-out rule with two widths before `EXTENSION`. Their meaning is not guessed; the rule is lost with a note (`LEF0003`).
- A length of a `LEF58_*` rule that is not a whole number of DBU is rounded to the nearest DBU, halves away from zero, with one note per layer (`LB0084`). The classic statements keep their own rules (the exact floor and ceiling of table thresholds, `LB0002` otherwise). ASAP7 writes twelve property lengths off its 1000 DBU grid, such as `EOLKEEPOUT 0.01825` (18) and the keep-out `EXTENSION 0.0125` (13); rounding them as the reference does keeps the checker in agreement with it.

Published defaults: an antenna statement before any `ANTENNAMODEL` of its layer belongs to `OXIDE1`, the default "for a new LAYER statement", and a statement given twice for one model keeps the last value [@lefdef60, p. 340]; the first case is a note (`LEF0011`). The same holds for a pin: a gate area or a cumulative ratio before any `ANTENNAMODEL` of the pin belongs to `OXIDE1`, the default "for a new PIN statement" [@lefdef60, p. 66] (`LEF0012`). The partial areas and the diffusion area of a pin do not depend on the oxide model [@lefdef60, p. 66], so they are kept once per pin, and the gate area and the three cumulative ratios per model. Pin areas stay in square microns like the layer areas; `THICKNESS` stays in microns, because the side wall area is a perimeter times it and the product is in square microns. A cut table entry `-` is stored as no value (`None`); the table's `DEFAULT` applies to it, as in the parser, and with no `DEFAULT` it has no spacing.

## Shape for queries and checks

The checker has two faces: cheap queries during the router's search (the spacing for a width and run length, the end-of-line spacing, the cut spacing of two cut classes, the enclosure of a via) and full checks over shapes. Both read the same `LayerRules` of `Arc<Library>`:

- Every reference is resolved when the library is built: layers are `LayerId`, and a cut class is its index in the layer's `cut_classes`, so a query never compares names.
- A cut class spacing table is dense and row major: `rows.len() * cols.len()` entries, read with `CutSpacingTable::entry(row, col)`.
- Width tables and corner spacing rows are ascending, so a query finds its row by a binary search or a scan from the front.
- `Library::validate` checks these shapes (class indices in range, unique class names, table sizes, ascending rows, one antenna entry per oxide model, non-empty antenna tables), so a reader of the data does not check them again.

Lengths are DBU (`i32`) like every other length of the library; the classic and the property rules use one type. Rule semantics (which spacing applies to a pair of shapes) live in `sc-drc`, not in the data types. `unhonoured_rule_warnings` names every stored layer rule that the router and the checker do not use yet (`DB0038` for the classic statements, `DB0041` for the rules on this page); a rule leaves the list when the checker uses it.

## Evidence

- The ASAP7 technology LEF (`asap7_tech_1x_201209.lef`, the kit's and the flow's copy, which differ only in six implant layers) reads with three notes, all global settings (`CLEARANCEMEASURE`, `USEMINSPACING`, `PROPERTYDEFINITIONS`); the sky130 technology LEF reads with notes for the current density rules, `USEMINSPACING`, `PROPERTYDEFINITIONS` and `LEF0011` for the cut layers whose antenna ratio comes before `ANTENNAMODEL` (`tests/it/tech_rules.rs` of `sc-lef`).
- The sky130 cell LEF files carry a gate area on every input pin and a diffusion area on output pins, without `ANTENNAMODEL`; they read with one folded note, `LEF0012` (`tests/it/tech_rules.rs` of `sc-lef`, `tests/it/sky130.rs` of `sc-libbuild`). The sky130 technology LEF gives `THICKNESS` on `li1` and the five metals (0.1, 0.35, 0.35, 0.8, 0.8, 1.2 um).
- The library build of ASAP7 stores the rules in DBU with the rounding above (`tests/it/asap7.rs` of `sc-libbuild`).
- The reference router's own test LEFs with `LEF58_*` rules (`gscl45nm.lef`, the gf180 technology LEF) read without an error; their unsupported properties and clauses are noted.

## What would change it

- A kit that uses a property or clause outside the list (for example a routing-layer `LEF58_SPACINGTABLE`, which the reference checker enforces) adds it here and to the reader.
- A published grammar for a property replaces the parser as the source and may change a clause's classification.
- A checker that needs a precomputed index (for example spacing by width as a lookup table) builds it from this data once per library, beside it, not instead of it.
