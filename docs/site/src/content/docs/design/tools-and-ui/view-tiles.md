---
title: Tile pyramid
description: The file of tiles that every viewer draws a placed and routed design from.
---

## Decision

A placed and routed design is shown from a pyramid of tiles in one file, built once per checkpoint by `siliconcraft tiles build` and read by every viewer. The viewer needs no database: it asks for the tiles that cover the screen and draws them.

**Groups.** A tile is stored as one blob per group: the placement group (rows, instances, blockages, I/O pins, labels) or one technology layer (its pins, obstructions and wires; for a cut layer its vias). A viewer asks for the groups it shows, so a placement view never downloads routing: `GET /v1/t/{id}/{group}/{z}/{x}/{y}` with the group `p` or the layer index, or `GET /v1/t/{id}/{z}/{x}/{y}?g=...` for several groups of one tile in one message (a round trip per tile, not per blob). Each blob has its own hash, the directory is sorted by `(z, x, y, group)`, an absent blob is empty, and the metadata lists the groups that have blobs. The representation rule and the deepening below are per layer, as before; the byte budget of a blob (99th percentile at most 256 KiB) applies per blob.

**Groups built on request.** A group of a pyramid can also be made when it is asked for: `sc_tiles::serve::tile_reply_with` gives a group name that is not `p` or a layer index to a function of the server, and serves what it answers as a layout tile (the blob hash as `ETag`, 304, 204 for an empty tile, the same cache control, 404 for an unknown group or content id, 503 for content in use and 500 for content that could not be made). The one group of this kind is `ctree-<build>`, the clock tree (`sc_tiles::ctree`: version, tile, origin, then the edges as columns of tree, node, place and four arrivals as f32, then the sinks the same way; one zstd frame with a checksum; the decoder takes counts only against the bytes left and `Limits`, and a test cuts a valid tile at every byte and gives it bombs). A group built on request is named by everything its content depends on.

**Layers.** A tile layer is a kind and, for the kinds that sit on a technology layer, the index of that layer. The kinds are rows, blockages, macros, I/O cells, instances, labels (instance, macro and I/O cell names), and on a technology layer I/O pins, cell pins, cell obstructions, wires, vias (the cut rectangles) and via enclosures below and above, each of the last four also as special wiring (`special_wires`, `special_vias`, `special_via_below`, `special_via_above`), so the power grid has its own vectors and its own rasters and a client can hide it at every level. An instance whose master is of class block (any subclass) is a macro and is in the kind macros only. An instance of a pad master (LEF class pad, any subclass: input, output, inout, power, spacer, area I/O; area I/O pads are included wherever they sit, not only in a ring) or of a corner cell of the I/O ring is an I/O cell and is in the kind `io_cells` only: the corner is decided by the library's I/O role (`Master::io_role`, an end cap with a corner subclass, the same rule as `Library::io_cells`), so a plain end cap stays an instance. Rings and covers stay instances (the I/O roles name a cover only as a bump or a bond pad, which are not cells of the ring). The build report counts each class (`macro_instances`, `pad_instances`, `io_corner_instances`, `ring_instances`, `cover_instances`). Macros and I/O cells are few and large, so the representation rule makes them vectors at every level. The name of a macro is in the label list of every tile it touches, at every level where the macro is a vector, once per tile (each ancestor tile passes up the labels of macros of its children, deduplicated by object, so a tile holds at most the names of the macros that overlap it), the name of an instance or of an I/O cell only at the finest level (so pad names show only there), in its lower left tile. The archive lists the typical size of the rectangles of each layer (the median width and height in DBU from a histogram of eight steps per octave, added over chunks, so the same at any thread count), which the client uses to match the brightness of a raster to its vectors. The archive lists the technology layers of the library in library order (name, routing or cut or other, preferred direction), and the layers that have content. Cell pins and obstructions come from the shapes of their master on each layer, with the pin as the object (obstructions have none). Wires are every live route segment: a path is its centre line widened by its width and lengthened by its extensions (default: half the width for regular wiring, none for special wiring), a `RECT` is itself, a `VIRTUAL` segment has no metal and is counted (`TIL0112`). Vias are every live via expanded to the rectangles of its definition (library or design, generated ones included) turned about its origin by the shared `turn_rect`. A via lives in the group of its cut layer: the cut rectangles are the kind `vias`, the rectangles on a layer below the cut are `via_below` and those above it `via_above`, all with the cut layer as their technology index, so one switch of the cut layer shows the whole via and the metal layers hold no vias. The client draws an enclosure with the colour and pattern of the routing layer next to the cut. A rectangle on a layer that is not next to the cut goes to the side it lies on and is counted (`TIL0122`); a via whose definition has no cut layer is counted and not drawn (`TIL0121`). The object of a wire or via is its net (object kinds regular or special), so picking one gives the net. A shape on a layer the library does not list, or any shape of a design without a library, keeps its index and gets the name `L<index>` (`TIL0113`); a via with no rectangles is counted (`TIL0114`).

**Grid.** The world is a square with a power-of-two side in database units (DBU), anchored at the lower left of the die (or of the features when the design has no die, reported as a note). Level `z` has `2^z x 2^z` tiles. A tile is 512 screen pixels wide at every level. The finest level `zmax` is the smallest level where the median instance is at least 16 pixels high (at most 16). Coordinates in a tile are exact DBU (`i32`).

**Representation rule.** Each (level, layer) is one thing for the whole design: vector in every tile or raster in every tile, so a level never mixes the two in one layer. At `zmax` every layer is vector. Below it, a layer is vector when its smallest feature is at least 2 pixels at that level and no tile holds more than 32,768 features; otherwise it is raster. A raster level keeps vector overlays only for blockages, I/O cells and for instances taller than 4 times the median (macros). When a tile of the instance based `zmax` holds more rectangles of a layer than the cap (a dense routed design), `zmax` grows to the level that the ratio of the largest tile to the cap asks for (a tile of the next level holds about a quarter, so the smallest `k` with `cap x 4^k` at least the largest tile) and then again while each level lowers the largest tile, up to level 16, so that no layer becomes a raster at the finest level (`TIL0115` gives the number of levels). The entries of the finest level are bounded: at most four per rectangle, at least 16,777,216 (48 bytes each), only one array of them alive at a time; a level that would need more is not built, the build stops and says so (`TIL0117`) and the tiles over the cap are reported (`TIL0111`). Shapes stacked on one another stay together at any depth: then the level stops growing and the tiles over the cap are reported (`TIL0111`), never truncated. The first vector level of each layer is in the build report.

**Encoding.** One tile is one zstd frame (level 9, checksum on) [@rfc8878] of: version, tile address, origin, vector blocks (object ids, positions and sizes as delta columns with zigzag varints), 512 x 512 coverage rasters (one sample per tile pixel) and labels. A raster is stored as 4-bit levels, two per byte: level `q = round(v * 15 / 255)`, at least 1 where anything covers, and it reads back as `q * 17`, so the encoding of a decoded tile is the same bytes. A decoded tile keeps the packed levels (`Raster`), and so does the texture of the window. The decoder never panics, checks every count against the bytes left and `Limits`, and allocates nothing from a count it has not checked (a fixed-seed property test runs in `cargo xtask ci`, `cargo xtask fuzz tiles` explores).

**Container.** `.sctiles`: a 128-byte header (it carries the content id, the world, the die and the database units per micron of the design's library, 0 when it has none; the content id covers all of them), the layer section (the layers with content, each with its typical size and its shape count, and the technology layers, bounded by the section length and checked against each other), a directory of 40-byte entries sorted by `(z, x, y, group)` (address, group, length, offset, 16 bytes of BLAKE3 of the blob), then the blobs, one per group of a tile. `Archive::open` maps the file read-only, so opening costs one header and directory check and a tile is a slice. Missing tiles are empty by definition and are not stored. An archive written before the shape counts were added fails to open at the layer section.

**Content id.** BLAKE3 over the grid (origin, side, `zmax`), the die, the layer list, the technology layer table (names, kinds, directions) and every directory entry in directory order (address, group, length, hash). It depends on the blobs, their groups and the grid, not on the thread count, the checkpoint hash or the time. One moved instance changes the blobs of its tiles and so the id of the archive. The server puts it in the URL (`/v1/t/{id}/{group}/{z}/{x}/{y}` for one blob, `/v1/t/{id}/{z}/{x}/{y}?g=...` for several groups of one tile), so an answer is immutable and cacheable.

**Build.** Enumerate the design to rectangles in parallel, expand each to its `zmax` tiles into one array of the final size (count first, then fill in place), sort by a total key (Morton code first), then walk the quadtree: the four children of a node are built in parallel, merged (vectors united, rasters downsampled 2 x 2 in 8 bits) and encoded. The output is the same at any thread count (tested at 1 and 4 threads, and on the full design below). Peak memory is the loaded design, the rectangles, the expanded array, the tile blobs and, per running task, one raster of 64 KiB per layer for each node of one chain of levels; it is not bounded by threads times a unit of work, because the sorted array is one allocation of the size of the design.

**`pmtiles`.** The PMTiles v3 container [@pmtiles-v3] is a similar idea (directory plus tile bytes, range requests). We do not use it. It has no place for per-tile hashes or the per-layer representation levels, it addresses tiles by a Hilbert id with run-length directory entries that we do not need, and the tile payload would still be ours. Our container is about 300 lines with a decoder under fuzz. What would change this: a need to open our files in third-party viewers, or a maintained Rust crate for PMTiles v3 reading and writing that carries our metadata.

## Evidence

Input: the redmule design on ASAP7 after placement (111,291,633 rectangles, 127,380,466 tile entries at `zmax`), world 2^21 DBU, `zmax` 8, 63,045 tiles. Host: the build machine, shared; the load average is listed with each run (the box was busy).

| | 28 threads | 1 thread |
| --- | --- | --- |
| build (enumerate to write, without the checkpoint load) | 10.6 s | 50.8 s |
| of which sort and expand ("bucket") | 7.1 s | 17.4 s |
| whole process (load included) | 33.7 s | 77.1 s |
| user + system CPU | 119 s + 11 s | 56 s + 8 s |
| peak RSS | 22.0 GB | 22.3 GB |
| load average at start / end | 56.6 / 49.8 | 22.3 / 11.2 |

The archive is 492,418,116 bytes at both thread counts, byte identical. The largest tile is 42,170 bytes (p99 30,370). The checkpoint load alone takes 12.9 GB of the peak. Filling the sorted array in place (count first, then fill) instead of joining per-chunk vectors moved the peak from 22.4 GB to 22.0 GB at 28 threads (load average 5.7 to 12.1 for the before run, 8.7 to 31 for the after run), within the noise of the runs, because the peak is in the tile walk and not in the bucket stage. The 4-bit rasters changed no memory.

Coarse levels were compared on the built-in route of `tile-route` (fit, four zooms, eight pans, four zooms out; 288 tiles, 154 of them below `zmax`) on the same design. Bytes of the coarse tiles, re-encoded:

| Variant | Coarse bytes | Change | Mean error (of 255) | Seen |
| --- | --- | --- | --- | --- |
| 8-bit rasters | 6,866,907 | | 0 | |
| 4-bit rasters, one per byte | 3,671,794 | -47% | 1.4 | not visible |
| 4-bit rasters, packed | 3,391,929 | -51% | 1.4 | not visible |
| 128 x 128 rasters, bilinear in the shader | 2,440,702 | -64% | 7.5 | sparse instances dimmer |
| 128 x 128 and 4-bit packed | 1,173,092 | -83% | 7.8 | dimmer, banding at low coverage |
| zstd dictionary per level (16 and 64 KiB), 8-bit | 6,844,771 and 6,791,164 with the dictionaries | -0.3% and -1.1% | | |

The packed 4-bit raster is stored: half the bytes with no visible change. The 128 x 128 rasters average a sparse feature away. A dictionary saves about 1% and adds a file per level, because the coarse levels have too few tiles to train on.

On the route with 50 ms round trip and 20 Mbit/s, 8 connections (`tile-route`, run on the build machine, load 70 to 75), the whole route took 8,209,528 bytes with 8-bit rasters and 4,692,795 with 4-bit (-43%; the finest level is vector and unchanged). The first sharp picture came at 391 ms and 222 ms, the 95th percentile of a zoom at 1,047 ms and 506 ms.

The fixture of `coarse_route_bytes_below_baseline` (a grid of 1,600 instances) is 60,158 bytes on the route with 8-bit rasters and 41,129 with 4-bit.

Input of the technology layers: the routed `cvfpu` design on sky130 (23,753,548 rectangles: 675 rows, 336,652 instances, 2,416 I/O pins, 2,303,974 cell pins, 6,130,253 obstructions, 3,136,115 wires, 11,843,463 via rectangles), 13 technology layers, 27 tile layers, world 2^21 DBU, `zmax` 5 (no deepening), 13,678 blobs of 1,151 tiles. Host: the shared build machine at a load average of 25 to 42.

| | 28 threads | 1 thread |
| --- | --- | --- |
| whole process (load included) | 4.4 s | 13.2 s |
| user + system CPU | 19.5 s + 2.0 s | 11.2 s + 1.6 s |
| peak RSS | 2.99 GiB | 2.72 GiB |

The archive is 127,077,050 bytes at both thread counts, byte identical (the checkpoint is 505 MB, 25 percent). A blob is at most 57,770 bytes and the 99th percentile is 47,035 (the viewer gate allows 262,144), because a group holds one layer of a tile and not all of them. On the replayed route (50 ms, 20 Mbit/s, 16 connections) the placement group alone takes 2,122,996 bytes in 300 requests, the first picture 141 ms, the pans 76 ms (95th percentile); with every group on and one message per tile the route takes 49,564,828 bytes in 321 requests (3,791 with one request per blob), the worst zoom is 0.99 of its floor and the 95th percentile of a pan is 881 ms (909 ms before): the bytes need that time on this link, and the viewer loads a group only when it is switched on.

The routed Ibex of the corpus (sky130; 442 MB checkpoint) has 411,022 instances, 2,930,895 cell pins, 13,621,991 obstructions, 3,220,132 wires and 12,801,804 via rectangles on 13 technology layers (12 groups), `zmax` 6 without deepening. At a load average of 15 to 17 on the build machine the archive is 174,805,522 bytes in 22,428 blobs (the largest 54,460 bytes, the 99th percentile 43,753), and the build takes 6.1 s for the whole process and 3.5 s from enumerate to write, with 25.4 s of CPU and 3.61 GiB peak RSS. A tile at the finest level with all 12 groups is 146,982 bytes in one batch reply. It is a manual entry of the viewer gate.

**Raster resolution and vector threshold.** A raster has one sample per tile pixel (512 x 512), because the client draws a level at up to twice its resolution and a raster of 256 x 256 made each sample cover up to four screen pixels. A feature is a vector from 2 pixels across. Measured on the routed Ibex above (`view-bench`, 50 ms and 20 Mbit/s, 16 connections, load average 15 to 27), against rasters of 256 x 256 and vectors from 4 pixels:

| | 256 x 256, from 4 px | 512 x 512, from 2 px, zstd 9 |
| --- | --- | --- |
| archive over checkpoint | 0.395 | 0.503 |
| 99th percentile of a blob | 43,763 | 99,082 |
| route, placement group | 2,401,256 bytes, 351 requests | 3,445,105 bytes, 351 requests |
| route, every group | 50,053,380 bytes, 379 requests | 87,392,282 bytes, 379 requests |
| pans (95th percentile), every group | 588 ms | 432 ms |

The rasters hold the growth: a blob of the coarse levels is 2.3 to 2.5 times larger. The compression level of the tiles was compared on the routed archive (240.4 MB at level 3, 222.0 MB at 9, 212.7 MB at 15, 202.7 MB at 19; the builds with checkpoint load take 6.6 s, 7.3 s, 11.1 s and 31.7 s): level 9 is stored. Vectors from 2 pixels instead of 4 (both at level 3) changed the placement route by -2.9 percent and the route with every group by +3.2 percent (3,612,957 and 93,155,415 bytes against 3,720,333 and 90,254,492), and lowered the worst zoom step from 1.295 to 1.101 of its floor. On `ibex-small` the archive is 0.273 of the checkpoint (0.188) and the placement route 190,995 bytes (202,434).

## What would change it

- A design whose blobs are over the byte budget of a tile: a limit on the bytes of a tile next to the cap on features, so that the finest level goes deeper for dense tiles of large rectangles too.
- A design whose layers have features below 2 pixels at most levels would be raster to `zmax`; a per-region choice then pays off, at the cost of the single representation per level.
- A client that shows a level raster as a texture of its own resolution could take the 128 x 128 rasters if the dimming of sparse features is accepted for a smaller transfer.
- A tile count so large that the directory no longer fits in memory (hundreds of millions) would need a two-level directory.
- A maintained PMTiles v3 crate with room for our metadata, or a need for third-party viewers.
