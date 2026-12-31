---
title: LEF
description: The LEF reader.
---

## Read and written

`lib.build` reads one technology LEF and the cell LEFs of the library. Their physical data goes into the compiled library (`.sclib`), with or without a Liberty file. Nothing writes LEF. See [sc-libbuild](/crates/sc-libbuild/). The sites are those of the technology LEF, then those of the cell LEF files; a site name defined twice is `LB0073`.

## Keywords

Keywords are case insensitive [@lefdef60, p. 7]: a statement keyword, the words after a block name (`DEFAULT` of a `VIA`, `GENERATE` and `DEFAULT` of a `VIARULE`) and `END LIBRARY` are read in any case, so `VIA VIA12 Default` of the ASAP7 technology LEF is a default via. Names stay case sensitive, and the name after `END` must match its block exactly. A keyword inside a statement (such as `DIRECTION horizontal`) is still compared in upper case and gives a diagnostic in another case.

## Pin and obstruction polygons

A `POLYGON` of a pin port or an obstruction [@lefdef60, p. 49] is read and stored in the library as the rectangles that cover it exactly, after the `RECT` shapes of the same pin or obstruction. A polygon that is not rectilinear, or has more than 4096 points, is `LB0072`. `POLYGON ITERATE` and `RECT ITERATE` are errors.

`SPACING` and `DESIGNRULEWIDTH` of an obstruction `LAYER` are skipped with a note (`LEF0003`) and the shapes are kept.

## Masks

The library keeps the mask data of the LEF files [@lefdef58wn, pp. 9 to 11]. Nothing places, routes or checks by it yet. Design page: [Masks and spacing of cell shapes](/design/library-and-delay/cell-shape-masks/).

| LEF | Library field |
|---|---|
| `MASK maskNum` of a layer, at least 2 | `Layer::masks`; without the statement the layer has one mask |
| `MASK maskNum` of a `RECT` or `POLYGON` of a pin port, an obstruction or a fixed via | `Shape::mask`, a field of every shape of the library |
| `FIXEDMASK` of any LEF file | `Library::fixed_mask` |
| `FIXEDMASK` of a macro | `Master::fixed_mask` |
| `LEF58_LAYERMASKSHIFT` (`LEF_CDN_LAYERMASKSHIFT`) in `PROPERTYDEFINITIONS`, with `MACROCLASS` | `Library::mask_shift` |
| The same property of a macro | `Master::mask_shift` |
| `MASK`, `DIFFMASK` and `SAMEMASK` of `LEF58_EOLKEEPOUT` | `EolKeepOut::mask` |
| `SAMEMASK` of a cut class `LEF58_SPACINGTABLE` | `CutSpacingTable::same_mask` |
| `SAMEMASK` and `MASK` of a routing `LEF58_SPACINGTABLE` | `RoutingSpacingTable::same_mask`, `RoutingTableKind::TwoWidths` |
| `MASK` of a `LEF58_AREA` rule | `AreaRule::mask` |
| `MASK` of a `LEF58_ENCLOSUREWITHEOL` rule | `EolEnclosure::mask` |
| `MASK` of a `LEF58_LINEENDGAP` condition | `LineEndGap::mask` |

A shape without `MASK` has no mask. It is never taken as mask 1. A shape or a rule that names a mask above the count of its layer is `LB0170`, and a fixed via with masks on some cuts only is `LB0172`. A pin or obstruction shape without `MASK`, on a layer with several masks, of a macro with `FIXEDMASK` is the warning `LB0171`; exempt are the layers that a mask shift statement names for the macro and an obstruction with its own `SPACING`. A `MASK` of a `LEF58_AREA` rule is kept (`AreaRule::mask`); the checker and the router take a shape as on any of the masks the rules name and say so (`DRC0107`). A `MASK` of a `LEF58_ENCLOSUREWITHEOL` rule is kept (`EolEnclosure::mask`); the rule then holds for metal of every mask (`DRC0108`).

## Routing data

The technology LEF also gives the routing data of the library (`Library.route`), in DBU with layers by ID:

- **Vias** (`VIA`) [@lefdef60, p. 88]. A fixed via keeps its rectangles; a rectilinear `POLYGON` is stored as the rectangles that cover it exactly, any other polygon is `LB0066`. A generated via (`VIARULE` with `CUTSIZE`, `LAYERS` and the rest) keeps its parameters and the rectangles they give: the cut array centred on the origin, then `ORIGIN` and `OFFSET`. Missing `ROWCOL`, `ORIGIN` and `OFFSET` take the published defaults (`LB0020`). A `PATTERN` or a cut array of odd width or height gives no rectangles (`LB0068`). The layers of a via must be one cut layer between two routing or masterslice layers (`LB0064`), and a via name is given once (`LB0070`). The generated vias of a file make at most 16 cuts per byte of the file, at least 65536 (`LB0071`), so the library stays in proportion to its input. Vias and via rules of a cell LEF are read and not stored (`LB0069`).
- **Via resistance**: the via `RESISTANCE`, else the cut layer resistance per cut divided by the number of cuts (`LB0020`). A generated via takes the cut resistance of its rule, else of its cut layer; its own `RESISTANCE` is ignored as the reference says (`LB0067`).
- **Via rules** (`VIARULE`, with or without `GENERATE`) [@lefdef60, pp. 99 to 101]: the layers with direction, width range, enclosure, cut rectangle, cut spacing and resistance, and the listed vias.
- **Layer rules**: `SPACING` with every clause of the routing and cut layer forms, including the 5.8 length threshold forms [@lefdef58, p. 318], `SPACINGTABLE` (`PARALLELRUNLENGTH`, `TWOWIDTHS`, `INFLUENCE` and the cut layer `ORTHOGONAL`), `AREA`, `MINWIDTH`, `MAXWIDTH`, `MINSTEP`, `MINENCLOSEDAREA`, cut `ENCLOSURE`, the layer `MANUFACTURINGGRID` and the density rules. Another spacing table form is an unknown construct (`LEF0004`) and its statement is dropped.
- **Keep-outs of `LEF58_EOLKEEPOUT`**, routing layers [@lefdef58nov24, pp. 647 to 659]: every rule of the string is kept in `eol_keepout`, with `eolWidth` (the upper width of the two width form), the three extensions, `EXCEPTWITHIN`, `CORNERONLY` and the mask clause; `clauses` holds `minEolWidth`, `RIGHTWAYONLY` or `WRONGWAYONLY`, `EXCEPTFROM`, `EXACTALIGNED`, `OTHEREOL`, `EXCEPTSAMESIDEMETAL`, `EXCEPTNOOPPSIDEMETAL`, `EXCEPTLINEENDSPACING` or `EXCEPTLINEENDGAP`, `EOLWITHINCUT`, `EXCEPTEOLSPACING` and `EXCEPTSAMEMETAL`. `minEolWidth` not below `maxEolWidth` is an error. A rule with `CLASS` or `FORWARDGAP` is lost and `EXTRAFORWARDKEEPOUT` is dropped, each with a note that names the clause.
- **Line end gaps of `LEF58_LINEENDGAP`**, routing layers: `LINEENDGAP gap WIDTH width [MASK maskNum]`, kept in `line_end_gaps`. It is a condition that `EXCEPTLINEENDGAP` names, not a rule of its own.
- **Area rules of `LEF58_AREA`** (`LEF_CDN_AREA`), routing layers [@lefdef58nov24, pp. 607 to 608]: every rule of the string, each closed by `;`, is kept in `area_rules` beside `AREA`, with `MASK`, `EXCEPTMINWIDTH`, `EXCEPTEDGELENGTH` (one or two lengths), `EXCEPTMINSIZE`, `EXCEPTSTEP`, `RECTWIDTH` and `EXCEPTRECTANGLE`. The clauses after `MASK` are alternatives, and `EXCEPTEDGELENGTH`, `EXCEPTMINSIZE` and `EXCEPTSTEP` come in that order; another order, a mask of 0, two lengths that do not ascend or an odd count of `EXCEPTMINSIZE` values is `LEF0005`. A rule with `LAYER trimLayer OVERLAP` is not read: the rule is dropped with a note (`LEF0003`) and the other rules of the string are kept.
- **Line end enclosures of `LEF58_ENCLOSUREWITHEOL`** (`LEF_CDN_ENCLOSUREWITHEOL`), routing layers [@lefdef58nov24, pp. 639 to 642]: every rule of the string, each closed by `;`, is kept in `eol_enclosures`, with `MASK`, `CUTWITHIN`, `EXCEPTNOCUTINOTHERMETALLENGTH`, `CUTCLASS`, `FROMABOVE` or `FROMBELOW`, and either `ENCLOSURE e EXCEPTLINEENDSPACING s` or one or more `ENCLOSURESPACING s e`. Every clause of the published form is read, in the published order. `CUTCLASS` names a class of a cut layer next to the routing layer, on an allowed side; the layer above may come later in the file. A class that no such layer defines, another order, a mask of 0 or a missing clause is `LEF0005`. A rule with a word that is not of the form is dropped with `LEF0004` and the other rules of the string are kept. On a layer of another kind the property is not applied (`LEF0003`).

- **I/O cell classes**: the `PAD` subclasses (`INPUT`, `OUTPUT`, `INOUT`, `POWER`, `SPACER`, `AREAIO`), `COVER BUMP` and the corner subclasses of `ENDCAP` are kept by the library build, which gives the I/O cells their roles (design page [I/O cell roles](/design/library-and-delay/io-cell-roles/)). An obstruction `POLYGON` with a diagonal edge is stored as its bounding rectangle (`LB0088`); a `PIN` given twice with the same direction and use keeps the ports of both (`LB0089`).
- **Layer properties**: the `LEF58_*` (and `LEF_CDN_*`) rules that the reference checker enforces on the kits: end of line spacing, end of line keep-out, line end gap, corner spacing, width tables, pitch, right way on grid, rectangles only, the layer type, cut classes, cut class spacing tables, cut class enclosures and the routing layer spacing tables of `LEF58_SPACINGTABLE` (`PARALLELRUNLENGTH`, `TWOWIDTHS` and `DIRECTIONALSPANLENGTH`) [@lefdef58nov24, pp. 835 to 849; @lefdef60nov24, pp. 835 to 849]. In a cut class spacing table with `LAYER`, `ALL` names every cut of a layer without cut classes; a table without `LAYER` that uses it is lost. `NOSTACK`, `NONZEROENCLOSURE` and `EXCEPTENCLOSURE` of the `LAYER` clause are kept. Each property string is read clause by clause; a clause the library does not model drops its rule with a note (`LEF0003`), an unknown word with `LEF0004`. Which properties, their grammar sources and the shape of the data are on the design page [Routing rule data](/design/routing/rule-data/). Other layer properties are noted.
- **`MINSIZE`, `MINIMUMCUT`** [@lefdef60, p. 332] **and the antenna rules** of a layer (one entry per oxide model; a statement before any `ANTENNAMODEL` belongs to `OXIDE1`, `LEF0011`).
- **`THICKNESS`** of a layer [@lefdef60, p. 333], in microns. **Pin antenna statements** [@lefdef60, pp. 64 to 67]: `ANTENNADIFFAREA`, `ANTENNAPARTIALMETALAREA`, `ANTENNAPARTIALMETALSIDEAREA` and `ANTENNAPARTIALCUTAREA` with an optional `LAYER` (no layer means all layers), and, per oxide model (`ANTENNAMODEL OXIDE1` to `OXIDE4`), `ANTENNAGATEAREA` and `ANTENNAMAXAREACAR`, `ANTENNAMAXSIDEAREACAR` and `ANTENNAMAXCUTCAR` (these three need a layer). Areas are square microns and stay in microns; layers become IDs (`LB0013` for an unknown name). A statement of a model before any `ANTENNAMODEL` belongs to `OXIDE1` (`LEF0012`); the partial areas and the diffusion area do not depend on the model. A statement given twice for one layer keeps the last value, and a pin given twice joins its antenna data. A negative value is an error (`LEF0005`). `ANTENNASIZE`, `ANTENNAMETALAREA` and `ANTENNAMETALLENGTH` (5.8 parser only) are noted.
- **Non-default rules** (`NONDEFAULTRULE`) [@lefdef60, p. 76]: `HARDSPACING`, the `LAYER` widths, spacings and wire extensions, `USEVIA`, `USEVIARULE` and `MINCUTS`. A `LAYER` must be a routing layer and a `MINCUTS` layer a cut layer (`LB0085`). A via defined inside the rule, `DIAGWIDTH` and `PROPERTY` are noted.

The router does not honour every rule; the rules stay data in the library. `sc_db::library::unhonoured_rule_warnings` returns a warning for each layer and each stored rule that the rule checker of the routing design does not cover: `DB0038` for `MAXWIDTH`, the density rules, the spacing clauses `SAMENET`, `NOTCHLENGTH`, `ENDOFNOTCHWIDTH`, `LENGTHTHRESHOLD` and `RANGE` with `INFLUENCE`, and the `TWOWIDTHS`, `INFLUENCE` and `ORTHOGONAL` spacing tables; `DB0041` for the layer property rules (among them the routing spacing tables with `SAMEMASK` or `MASK`; the others are checked), a `MASK` count, the mask clause of a keep-out rule, `SAMEMASK` of a cut class table, `MINSIZE`, `MINIMUMCUT` and the antenna rules. `PROTRUSIONWIDTH`, `ARRAYSPACING`, `PREFERENCLOSURE`, `WIREEXTENSION`, `ANTENNALENGTHFACTOR`, the diagonal rules and the current density rules are ignored with a note.

Lengths become DBU and must be whole, except the bounds whose test the reference states. A width or run length of a `PARALLELRUNLENGTH` table applies to objects greater than it [@lefdef60, p. 374], and every length of the library is a whole number of DBU, so the value is stored as its floor: the same objects pass the test. The ASAP7 technology LEF writes these values a quarter DBU below a grid point (`0.39975` at 1000 DBU per micron becomes 399). The `WIDTH minWidth TO maxWidth` range of a via rule layer is for widths from `minWidth` to `maxWidth`, both included [@lefdef60, p. 105], so the minimum is stored as its ceiling and the maximum as its floor (ASAP7 `0.2335 TO 0.2345` becomes 234 to 234). The bounds of a routing layer `LEF58_SPACINGTABLE` table are stored the same way: the floor of a bound that a value must be greater than (run lengths, widths and the span lengths of rows), and the ceiling of one that a value must be less than or at least (`EXCEPTEOL`, both ends of `EXCEPTWITHIN`, every required spacing, `EOLSPACING` and `SPACINGTOMINSPAN`) [@lefdef58nov24, pp. 835 to 849]. Any other length of a layer property rule off the grid, among them the values of these tables that are compared for equality (the exact spacings and the span lengths of `EXACTSPANLENGTHSPACING`), is rounded to the nearest DBU, halves away from zero, with one note per layer (`LB0084`), as the reference router's reader does. Every other length off the grid is `LB0002`.

On the sky130 technology LEF the build stores 25 fixed vias, 25 generate rules and the rules of each layer, with no unknown construct.

## Round trip

None: there is no writer. The cell LEF files are taken in the order of the blake3 of their bytes, so the order on the command line changes nothing.

## Coverage

The reference is LEF/DEF 6.0 [@lefdef60]; the reader accepts `VERSION` 5.7, 5.8 and 6.0. Every construct of the 6.0 reference, every construct that 6.0 removes (cited from the 5.8 reference [@lefdef58]) and every obsolete block the Si2 5.8 parser reads is supported, ignored with a note, or an error. Ignored and unknown constructs give one folded diagnostic per construct with a count (`LEF0003`, `LEF0004`). A `UNITS` factor other than 1 for `TIME` or `RESISTANCE` is ignored with a note (`LEF0014`): the LEF/DEF references fix these units and say that other factor values are ignored [@lefdef60nov24; @lefdef58nov24], so the values of the file are read as nanoseconds and ohms. The references except the capacitance from the fixed units, say that one LEF capacitance unit is 1 picofarad and give no rule that scales a value by the factor (their Convert Factors section covers only the database unit); a `CAPACITANCE` factor other than 1 is not applied and is a warning (`LEF0016`), and the capacitances of the file are read as picofarads. A factor that is not positive is `LEF0006`.

## Versions

The What's New documents give the differences between the versions:

- 5.8 adds multi-patterning masks: `MASK` on a layer, `FIXEDMASK`, and `MASK` on macro shapes and vias [@lefdef58wn, pp. 9 to 11]. It removes nothing, so a 5.7 file is read with the 5.8 rules without these.
- 6.0 adds `PROPERTY` on sites, macro shapes and vias with the `SITE` and `PORTOBS` property types, `MANUFACTURINGGRID` on every layer, `OBSSPACING` in a macro, and `REAL`, `ABSTRACT` and `NOROUTE` on obstruction layers [@lefdef60wn, pp. 9 to 12]. It removes `NETEXPR` from macro pins and the `LEF58_OBSSPACING` and `LEF58_MANUFACTURINGGRID` properties [@lefdef60wn, p. 13], and aliases for every version [@lefdef60wn, p. 35]. The documented prefix of the `LEF58_` properties becomes `LEF_CDN_`, and a reader accepts both [@lefdef60, p. 16].
- 6.0 ignores `SPACING`, `DESIGNRULEWIDTH` and `EXCEPTPGNET` on pin shapes [@lefdef60, p. 49], and `REAL`, `ABSTRACT` and `NOROUTE` too [@lefdef60wn, p. 11]; the 5.8 reference applies `DESIGNRULEWIDTH` to pins as well [@lefdef58, p. 47].

How the reader handles them:

- A construct that the declared version does not define gives a folded warning, `LEF0007`, and is read or skipped as the construct table says. A file without `VERSION` (`LEF0008`) or with another version, such as 5.5 (`LEF0009`), is read without these checks, with one note when it uses such constructs.
- `SPACING` and `DESIGNRULEWIDTH` on a pin port layer are an error (`LEF0002`) unless the file declares 6.0, where they are skipped with a note (`LEF0010`).
- The layer `MANUFACTURINGGRID` is a layer rule of the library. The other 6.0 additions are not values the compiled library holds, so the reader skips each with a note: properties and their types, `OBSSPACING` and the obstruction kinds. A shape with `REAL`, `ABSTRACT` or `NOROUTE` keeps its rectangle.
- The 6.0 reference leaves out three 5.8 constructs without a What's New entry: `LENGTHTHRESHOLD` and `USELENGTHTHRESHOLD` in a routing layer `SPACING` [@lefdef58, p. 318] and the message facility (`&CREATEFILE` and the others) [@lefdef58, p. 529]. The reader reads the first two into the layer rule and rejects the message facility.

The inventory (`crates/sc-lef/data/lef-inventory.tsv`) cites a page of the 6.0 reference for each construct it has, the 5.8 reference otherwise, and the What's New page of each addition and removal. The `LEF58_*` forms that only the November 2024 editions define (the keep-out rule, and clauses of the cut table and the cut enclosure) cite those editions [@lefdef58nov24; @lefdef60nov24]. A test checks each citation against the local copies of the documents. Tests read a hand-written LEF 6.0 library (`crates/sc-io/testdata/lef/lef60.lef`) with notes only, and the same file declared as 5.8 with a `LEF0007` warning for each 6.0 construct, including those inside the via statements and the property definitions that the reader skips. No LEF file of the sky130 libraries or the OpenROAD sources in the development shell declares 6.0; the sky130 cell files declare 5.5.

See the [LEF coverage](/coverage/lef/) and the codes with prefix `LEF` in the [code reference](/reference/codes/). Code: `crates/sc-lef/src/`.
