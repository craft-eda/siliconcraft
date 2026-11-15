---
title: sc-io
description: Readers and writers for external formats.
---

Layer 2.

`sc-io` owns the readers and writers for external formats:

- Liberty reader,
- LEF reader,
- Verilog reader, loader and writer,
- DEF reader, loader and writer,
- SDC reader,
- Bookshelf reader, masters, loader and writer,
- SPEF writer (no reader),
- GDS stream records, the layer map reader, the cell stream scanner and the chunked encoder (`gds/`),
- spans, number parsing, the construct tables and the coverage report, and the codes.

It depends on `sc-api`, `sc-core`, `sc-db`, `roxmltree`, `serde_json` and `winnow`. Loaders write into the database through `Txn`. Codes use the prefixes `BKS`, `DEF`, `IO`, `LEF`, `LIB`, `SDC`, `SPF` and `VLG`, and `GDS`.

What each reader accepts is on the [coverage](/coverage/) pages. Design pages: [DEF import](/design/formats-and-io/def-import/), [Verilog netlists](/design/formats-and-io/verilog-netlists/), [SDC reader](/design/formats-and-io/sdc-reader/), [Bookshelf masters](/design/formats-and-io/bookshelf-masters/), [SPEF writer](/design/formats-and-io/spef-writer/), [GDS stream out](/design/formats-and-io/gds-stream-out/).
