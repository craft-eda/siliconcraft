---
title: sc-io
description: Readers and writers for external formats.
---

Layer 2.

`sc-io` maps external formats into the database and writes them back:

- Verilog loader and writer (the reader is `craft-verilog`),
- DEF loader, annotator, route loader and writer (the reader is `sc-def`),
- SDC database mapper and netlist port bridge (the reader, writer and parse model are `sc-sdc`),
- Bookshelf loader and writer (the reader and the masters are `sc-bookshelf`),
- the GDS stream plan and chunked encoder (`gds/write.rs`; the records, the layer map reader and the cell stream scanner are `sc-gds`),
- the loader and writer codes.

The LEF reader is `craft-lef`, the route guide and ISPD 2008 readers are `sc-routefmt`, the SPEF reader and writer are `sc-spef`, and the Liberty reader is `craft-liberty`.

It depends on `craft-api`, `craft-core`, `craft-db`, `sc-def`, `sc-sdc`, `craft-format`, `craft-verilog`, `sc-bookshelf`, `sc-gds` and `serde_json`. Loaders write into the database through `Txn`. Codes use the prefixes `BKS` (loader and writer), `DEF` (loader and writer), `VLG` (loader and writer) and `GDS` (writer).

What each reader accepts is on the [coverage](/coverage/) pages. Design pages: [DEF import](/design/formats-and-io/def-import/), [Verilog netlists](/design/formats-and-io/verilog-netlists/), [SDC reader](/design/formats-and-io/sdc-reader/), [Bookshelf masters](/design/formats-and-io/bookshelf-masters/), [GDS stream out](/design/formats-and-io/gds-stream-out/).
