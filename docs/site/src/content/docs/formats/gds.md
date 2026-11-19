---
title: GDS stream and layer map
description: The GDSII stream writer and the layer map file it reads.
---

## Written, not read

`io.write_gds` writes the placed and routed design as a GDSII stream [@gdsii-stream-format], plain (`.gds`) or gzip compressed (a name that ends in `.gz`). The records are `HEADER`, `BGNLIB`, `LIBNAME`, `UNITS`, `BGNSTR`, `STRNAME`, `BOUNDARY`, `SREF`, `TEXT`, `LAYER`, `DATATYPE`, `TEXTTYPE`, `XY`, `SNAME`, `STRANS`, `ANGLE`, `STRING`, `ENDEL`, `ENDSTR` and `ENDLIB`. Every time field is zero. There is no reader for the design; the stream of the cells is only scanned for structure names, references and units, and copied.

The command and its parameters are in the [command reference](/reference/commands/). The decisions are on the page [GDS stream out](/design/formats-and-io/gds-stream-out/).

## The layer map

The layer map is a technology file of the layout viewer KLayout, in the `lefdef` element of its reader options: the `layer_map(...)` string names every stream layer and datatype, and the suffix elements say which name a LEF layer has for wires, via shapes, pins and labels. The technology files of the sky130 and ASAP7 platforms are read as they are. An element the reader does not list is an error (`GDS0002`); elements that carry no layer map data are one note (`GDS0003`). The [coverage](/coverage/gds-layer-map/) page lists every element and how it is treated.

Code: `crates/sc-gds/src/` (the records, the layer map reader and the cell scanner) and `crates/sc-io/src/gds/` (the stream writer). Codes with prefix `GDS` are in the [code reference](/reference/codes/).
