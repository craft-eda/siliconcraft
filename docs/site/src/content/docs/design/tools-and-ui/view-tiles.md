---
title: Tile pyramid
---

## Decision

A placed design is shown from a pyramid of tiles in one file, built once per checkpoint by `sc tiles build` and read by every viewer. The viewer needs no database: it asks for the tiles that cover the screen and draws them.

**Grid.** The world is a square with a power-of-two side in database units (DBU), anchored at the lower left of the die (or of the features when the design has no die, reported as a note). Level `z` has `2^z x 2^z` tiles. A tile is 512 screen pixels wide at every level. The finest level `zmax` is the smallest level where the median instance is at least 16 pixels high (at most 16). Coordinates in a tile are exact DBU (`i32`).

**Representation rule.** Each (level, layer) is one thing for the whole design: vector in every tile or raster in every tile, so a level never mixes the two in one layer. At `zmax` every layer is vector. Below it, a layer is vector when its smallest feature is at least 4 pixels at that level and no tile holds more than 32,768 features; otherwise it is raster. A raster level keeps vector overlays only for blockages and for instances taller than 4 times the median (macros). A tile over the feature cap at `zmax` is reported (`TIL0111`), never truncated. The first vector level of each layer is in the build report.

**Encoding.** One tile is one zstd frame (level 3, checksum on) [@rfc8878] of: version, tile address, origin, vector blocks (object ids, positions and sizes as delta columns with zigzag varints), 256 x 256 coverage rasters and labels. A raster is stored as 4-bit levels, two per byte: level `q = round(v * 15 / 255)`, at least 1 where anything covers, and it reads back as `q * 17`, so the encoding of a decoded tile is the same bytes. The decoder never panics, checks every count against the bytes left and `Limits`, and allocates nothing from a count it has not checked (a fixed-seed property test runs in `cargo xtask ci`, `cargo xtask fuzz tiles` explores).

**Container.** `.sctiles`: a 128-byte header, a directory of 40-byte entries sorted by `(z, x, y)` (address, length, offset, 16 bytes of BLAKE3 of the tile bytes), then the tile bytes. `Archive::open` maps the file read-only, so opening costs one header and directory check and a tile is a slice. Missing tiles are empty by definition and are not stored.

**Content id.** BLAKE3 over the header fields and every directory entry in directory order. It depends on the tile bytes and the grid only, not on the thread count, the checkpoint hash or the time. One moved instance changes the id of its tiles and so the id of the archive. The server puts it in the URL (`/v1/t/{id}/{z}/{x}/{y}`), so a tile answer is immutable and cacheable.

**Build.** Enumerate the design to rectangles in parallel, expand each to its `zmax` tiles into one array of the final size (count first, then fill in place), sort by a total key (Morton code first), then walk the quadtree: the four children of a node are built in parallel, merged (vectors united, rasters downsampled 2 x 2 in 8 bits) and encoded. The output is the same at any thread count (tested at 1 and 4 threads, and on the full design below). Peak memory is the loaded design, the rectangles, the expanded array and the tile blobs; it is not bounded by threads times a unit of work, because the sorted array is one allocation of the size of the design.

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

## What would change it

- A design whose layers have features below 4 pixels at most levels would be raster to `zmax`; a per-region choice then pays off, at the cost of the single representation per level.
- A client that shows a level raster as a texture of its own resolution could take the 128 x 128 rasters if the dimming of sparse features is accepted for a smaller transfer.
- A tile count so large that the directory no longer fits in memory (hundreds of millions) would need a two-level directory.
- A maintained PMTiles v3 crate with room for our metadata, or a need for third-party viewers.
