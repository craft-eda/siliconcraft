---
title: Formats
description: What SiliconCraft reads and writes, per format.
sidebar:
  order: 0
---
One page per format. Each says what is read and written, whether a written file reads back to the same design, and where the coverage is.

| Format | Read | Written |
|---|---|---|
| [Liberty](/formats/liberty/) | yes | no |
| [LEF](/formats/lef/) | yes | no |
| [DEF](/formats/def/) | yes | yes |
| [Verilog netlist](/formats/verilog/) | yes | yes |
| [SDC](/formats/sdc/) | yes | no |
| [Bookshelf](/formats/bookshelf/) | yes | yes |
| [SPEF](/formats/spef/) | no | yes |
| [SDF](/formats/sdf/) | no | yes |
| [SAIF](/formats/saif/) | yes | no |
| [GDS stream and layer map](/formats/gds/) | layer map only | GDS |
| [RTL frontend](/formats/rtl/) | yes | no |
| [Word IR text form](/formats/word-text/) | yes | yes |
| [Pin rule file](/formats/pin-rules/) | yes | no |
| [Equivalence record](/formats/equiv-record/) | yes | yes |
| [Placement bundle](/formats/placement-bundle/) | yes | yes |
| [Floorplan constraint file](/formats/blocks/) | yes | no |
| [Offload configuration and job contract](/formats/offload/) | configuration, job status and result | job request |
| [UPF](/formats/upf/) | yes | no |

The Liberty reader is in `craft-liberty`, the Verilog reader in `craft-verilog`, the Bookshelf reader in `sc-bookshelf`, the SAIF reader in `sc-saif`, the route guide and ISPD 2008 readers in `sc-routefmt` and the GDS records, layer map reader and cell scanner in `sc-gds`; the other readers and writers, and the Verilog and Bookshelf loaders and writers, are in [sc-io](/crates/sc-io/); the RTL frontend is in [craft-frontend](/crates/craft-frontend/). The Word IR text form is read and written by [craft-word](/crates/craft-word/); it has no reader in sc-io and no generated coverage page, and the construct table of its page is its inventory. The pin rule file is our own format, read by [sc-pins](/crates/sc-pins/); the key table of its page is its inventory. The equivalence record is our own format, written by `io.write_equiv_record` and read by `fc-search`; the construct table of its page is its inventory. The placement bundle is our own format, read and written by `sc-bundle`; the tables of its page are its inventory. The floorplan constraint file is our own format, read by `sc-blocks`; the key tables of its page are its inventory. The offload configuration and the job files are our own formats, read by `sc-cmd-offload` and `craft-worker`; the tables of their page are their inventory. The UPF reader is in `sc-upf`, on the Tcl sandbox of `craft-tclcore`. Every reader classifies each construct of its published reference as supported, ignored with a note, or error. The [coverage](/coverage/) pages are generated from those tables and are the list of what a reader accepts. The [code reference](/reference/codes/) lists every diagnostic.
