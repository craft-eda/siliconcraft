---
title: LEF
description: The LEF reader.
---

## Read and written

`lib.build` reads one technology LEF and the cell LEFs of the library. Their physical data goes into the compiled library (`.sclib`). Nothing writes LEF. See [sc-libbuild](/crates/sc-libbuild/).

## Round trip

None: there is no writer. The cell LEF files are taken in the order of the blake3 of their bytes, so the order on the command line changes nothing.

## Coverage

The reference is LEF/DEF 6.0 [@lefdef60]; the reader accepts `VERSION` 5.7, 5.8 and 6.0. Every construct of the 6.0 reference, every construct that 6.0 removes (cited from the 5.8 reference [@lefdef58]) and every obsolete block the Si2 5.8 parser reads is supported, ignored with a note, or an error. Ignored and unknown constructs give one folded diagnostic per construct with a count (`LEF0003`, `LEF0004`). A `UNITS` factor other than 1 is `LEF0006`.

## Versions

The What's New documents give the differences between the versions:

- 5.8 adds multi-patterning masks: `MASK` on a layer, `FIXEDMASK`, and `MASK` on macro shapes and vias [@lefdef58wn, pp. 9 to 11]. It removes nothing, so a 5.7 file is read with the 5.8 rules without these.
- 6.0 adds `PROPERTY` on sites, macro shapes and vias with the `SITE` and `PORTOBS` property types, `MANUFACTURINGGRID` on every layer, `OBSSPACING` in a macro, and `REAL`, `ABSTRACT` and `NOROUTE` on obstruction layers [@lefdef60wn, pp. 9 to 12]. It removes `NETEXPR` from macro pins and the `LEF58_OBSSPACING` and `LEF58_MANUFACTURINGGRID` properties [@lefdef60wn, p. 13], and aliases for every version [@lefdef60wn, p. 35]. The documented prefix of the `LEF58_` properties becomes `LEF_CDN_`, and a reader accepts both [@lefdef60, p. 16].
- 6.0 ignores `SPACING`, `DESIGNRULEWIDTH` and `EXCEPTPGNET` on pin shapes [@lefdef60, p. 49], and `REAL`, `ABSTRACT` and `NOROUTE` too [@lefdef60wn, p. 11]; the 5.8 reference applies `DESIGNRULEWIDTH` to pins as well [@lefdef58, p. 47].

How the reader handles them:

- A construct that the declared version does not define gives a folded warning, `LEF0007`, and is read or skipped as the construct table says. A file without `VERSION` (`LEF0008`) or with another version, such as 5.5 (`LEF0009`), is read without these checks, with one note when it uses such constructs.
- `SPACING` and `DESIGNRULEWIDTH` on a pin port layer are an error (`LEF0002`) unless the file declares 6.0, where they are skipped with a note (`LEF0010`).
- None of the 6.0 additions is a value the compiled library holds, so the reader skips each with a note: properties and their types, the layer grid, `OBSSPACING` and the obstruction kinds, which only routing and extraction use. A shape with `REAL`, `ABSTRACT` or `NOROUTE` keeps its rectangle.
- The 6.0 reference leaves out three 5.8 constructs without a What's New entry: `LENGTHTHRESHOLD` and `USELENGTHTHRESHOLD` in a routing layer `SPACING` [@lefdef58, p. 318] and the message facility (`&CREATEFILE` and the others) [@lefdef58, p. 529]. The reader ignores the first two with the layer rule and rejects the message facility.

The inventory (`crates/sc-io/data/lef-inventory.tsv`) cites a page of the 6.0 reference for each construct it has, the 5.8 reference otherwise, and the What's New page of each addition and removal. A test checks each citation against the local copies of the documents. Tests read a hand-written LEF 6.0 library (`crates/sc-io/testdata/lef/lef60.lef`) with notes only, and the same file declared as 5.8 with a `LEF0007` warning for each 6.0 construct, including those inside the via statements and the property definitions that the reader skips. No LEF file of the sky130 libraries or the OpenROAD sources in the development shell declares 6.0; the sky130 cell files declare 5.5.

See the [LEF coverage](/coverage/lef/) and the codes with prefix `LEF` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/lef/`.
