---
title: sc-io
description: Readers and writers for external formats.
---

Layer 2.

`sc-io` owns the readers and writers for external formats:

- LEF reader,
- Verilog loader and writer (the reader is `sc-verilog`),
- DEF reader, loader and writer,
- SDC reader,
- Bookshelf reader, masters, loader and writer,
- SPEF writer (no reader),
- GDS stream records, the layer map reader, the cell stream scanner and the chunked encoder (`gds/`),
- the construct tables and the codes.

It depends on `sc-api`, `sc-core`, `sc-db`, `sc-format`, `sc-text`, `sc-verilog`, `roxmltree` and `serde_json`. Loaders write into the database through `Txn`. Codes use the prefixes `BKS`, `DEF`, `LEF`, `SDC`, `SPF`, `VLG` (loader and writer) and `GDS`.

What each reader accepts is on the [coverage](/coverage/) pages. Design pages: [DEF import](/design/formats-and-io/def-import/), [Verilog netlists](/design/formats-and-io/verilog-netlists/), [SDC reader](/design/formats-and-io/sdc-reader/), [Bookshelf masters](/design/formats-and-io/bookshelf-masters/), [GDS stream out](/design/formats-and-io/gds-stream-out/).
