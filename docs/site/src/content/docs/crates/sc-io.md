---
title: sc-io
description: Readers and writers for external formats.
---

Layer 2.

`sc-io` maps external formats into the database and writes them back:

- LEF reader,
- Verilog loader and writer (the reader is `sc-verilog`),
- DEF reader, loader and writer,
- SDC reader,
- Bookshelf loader and writer (the reader and the masters are `sc-bookshelf`),
- the GDS stream plan and chunked encoder (`gds/write.rs`; the records, the layer map reader and the cell stream scanner are `sc-gds`),
- the construct tables of its readers and the codes.

The route guide and ISPD 2008 readers are `sc-routefmt`, the SPEF writer is `sc-spef`, and the Liberty reader is `sc-liberty`.

It depends on `sc-api`, `sc-core`, `sc-db`, `sc-format`, `sc-text`, `sc-verilog`, `sc-bookshelf`, `sc-gds` and `serde_json`. Loaders write into the database through `Txn`. Codes use the prefixes `BKS` (loader and writer), `DEF`, `LEF`, `SDC`, `VLG` (loader and writer) and `GDS` (writer).

What each reader accepts is on the [coverage](/coverage/) pages. Design pages: [DEF import](/design/formats-and-io/def-import/), [Verilog netlists](/design/formats-and-io/verilog-netlists/), [SDC reader](/design/formats-and-io/sdc-reader/), [Bookshelf masters](/design/formats-and-io/bookshelf-masters/), [GDS stream out](/design/formats-and-io/gds-stream-out/).
