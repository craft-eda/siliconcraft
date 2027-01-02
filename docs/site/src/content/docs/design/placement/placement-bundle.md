---
title: Placement bundle
description: Why a placement problem goes to another program as a JSON manifest plus raw column files, named by hash, and how a part is read in parallel.
---

## Decision

A placement problem can be exchanged as a [placement bundle](/formats/placement-bundle/): three parts (netlist, floorplan, result), each a directory with a JSON manifest and one raw little-endian file per column. The manifest names every column file by its blake3 hash [@blake3-spec], and a part is named by the hash of its manifest. `sc-bundle` reads and writes the parts; it needs no database, so a program built from it alone (a converter, an engine on another host) can use it. `blocks.resolve` writes a floorplan part from a [floorplan constraint file](/design/placement/blocks/); the offload commands send a bundle that is given as an input, with its column files.

- **Columns.** A node, net or pin property is one array: `node_w`, `pin_dx`, the CSR `net_start` into the pins. A reader in any language reads a column with one call that knows only the dtype (a file read into an array of that type), with no parser and no library.
- **Manifest.** The counts, the cluster paths, the die, the rows and the block table are small and go into the JSON manifest, which a person can read. Every field and column is in the tables of the format page; an unknown one is refused.
- **Hashes.** A part names its columns by hash and the parts that it belongs to by their manifest hashes. So a new floorplan does not change the netlist part, two copies of a part compare by one hash, and a store that keeps files by hash keeps a column once however many jobs name it.
- **Three parts.** The netlist part holds what does not change while a floorplan is tried, the floorplan part what each try changes, and the result part what a placer returns. A result names both parts it was made from.
- **Orientation.** The block table names an orientation as DEF does, through `craft_core::geom::Orient`, the one orientation type of the workspace. `node_orient` holds a code: 0 to 3 are N, FN, FS and S, so a mirror is a bit (bit 0 about the y axis, bit 1 about the x axis) and two mirrors compose by exclusive or; 4 to 7 are the turned orientations. `orient_code` and `orient_of_code` are the one map between the two.

```mermaid
flowchart TD
  m["Manifest (JSON): counts, clusters, die, blocks, column table"]
  m --> c1["node_w.bin: i32 x nodes"]
  m --> c2["net_start.bin: u64 x (nets + 1)"]
  m --> c3["pin_node.bin: u32 x pins"]
  c1 & c2 & c3 --> h["each named by its blake3 hash"]
  h --> part["part hash = blake3 of the manifest bytes"]
```

## Reading a part

A reader trusts nothing in a part. Each column is checked against the manifest and the counts before a value is used (the order of the checks is on the format page), and the memory it takes is the size of the file on disk, checked first. A count in a manifest never sizes an allocation by itself: `counts.nodes` gives the length a column must have, and the column is read only when its file has exactly that many bytes. References (CSR starts, pin nodes, clusters, box sets, blocks, codes) are checked over the whole column before the part is returned.

**Parallel plan.** The large columns are read at the same time (`rayon::join`: every column of the netlist part, the six node columns of the floorplan part, both columns of the result part; the small columns of the floorplan part follow one after the other), and the hash of each column runs on all threads (blake3 is a tree of 1 KiB chunks, so one input splits over threads with the same result [@blake3-spec]). The value checks run in parallel over the entries and name the first bad entry. When several columns are bad, the error is that of the first column in a fixed order, so the diagnostic is the same at any thread count (tested at 1, 2, 4 and 8 threads). The file reads are one sequential read per column; the part is as parallel as it has columns of similar size, and the hash and the checks are parallel within a column.

**Memory.** A reader allocates no more than the files the manifest names, after their sizes match the manifest and the part counts; a count alone never sizes an allocation, but the files themselves are trusted to be what the user means to open. The format page says how a caller bounds a part of unknown origin (read the header, check the counts). An open part holds its columns as owned vectors, the size of its files, and nothing else of that size: the hash runs over the bytes in place, and the checks allocate nothing per entry. A writer holds one buffer of 1 MiB per open column. Columns are read, not mapped: a mapping of a file that another process writes (the converter, the engine) needs a private copy to be safe, which costs the same as the read.

## Measurements

A synthetic netlist part: 50 million nodes, one net per node, four pins per net (200 million pins), 64 clusters; the columns are 3291 MiB on disk. The tests `measure_write` and `measure_open` of `sc-bundle` (`tests/it/measure.rs`, ignored by default; the node count is `SC_BUNDLE_NODES`) write it and open it, each in its own process, in a release build, on a 16-core slot of a shared Linux compute host whose 1 minute load average was 9 to 12 during the runs (other jobs ran on it), from the page cache (the part was written just before). Wall time and CPU time (user plus system, from `/proc/self/stat`) are those of `Netlist::open` alone; peak RSS is that of the process. The one-thread share is the part of the samples (one every millisecond, from `/proc/self/task`, the sampling thread left out) with exactly one thread of the process running, among the samples with at least one. All runs are one job on one host, two runs per thread count, back to back:

| Threads | Wall (s) | CPU (s) | Efficiency | One thread busy | Peak RSS (MiB) |
|---|---|---|---|---|---|
| 1 | 0.94, 0.99 | 0.95, 1.01 | 1.01, 1.02 | 1.00, 1.00 | 3293, 3293 |
| 4 | 0.28, 0.28 | 1.11, 1.07 | 0.98, 0.97 | 0.01, 0.00 | 3293, 3293 |
| 8 | 0.19, 0.20 | 1.29, 1.26 | 0.84, 0.78 | 0.00, 0.01 | 3294, 3294 |
| 16 | 0.15, 0.16 | 1.27, 1.34 | 0.51, 0.53 | 0.00, 0.00 | 3295, 3295 |

The efficiency is the CPU time over the wall time times the threads. The work is the hash and the checks: the CPU time grows by about a third from 1 to 16 threads, and the share of the wall time with one thread busy is at most 1 percent from 4 threads on, so no serial part shows. From 8 to 16 threads the wall time falls by a fifth and the efficiency drops to about 0.5: the read and the hash of 3.3 GB in 0.15 s is bound by the memory of the host, which other jobs shared during these runs. The peak memory is the columns (3291 MiB) and 2 to 4 MiB more, at every thread count, as stated above. Writing the part, streamed in blocks of 65,536 values, took 3.1 s with a peak RSS of 110 MiB. A part read from disk instead of the page cache is bound by the disk.

## Choices and crates

| Need | Choice | Why |
|---|---|---|
| Column bytes as typed slices | `bytemuck` (MIT, Apache-2.0 or Zlib; already in the workspace) | Casts between `[u8]` and `[T]` for plain types without `unsafe` in our code. |
| Hash of a column | `blake3` with its `rayon` feature (the hash of `craft-core::digest`) | One hash for the workspace; a tree hash that splits over threads. |
| Column format | Raw little-endian arrays | Apache Arrow IPC and Parquet (the `parquet` crate is in the workspace for `metrics.parquet`) were considered: both need their library on the far side to read a column, and Parquet decodes pages, while a raw array is read into memory as it is. Compression is left out: the columns are mostly small integers, but the bundles go over a local network or a shared disk. |
| Text alternative | Not used | The Bookshelf text of the placement contests [@ispd05] is parsed line by line by every reader and carries no hash; the bundle is for problems of millions of nodes that several programs read many times. `sc-bookshelf` stays the reader of Bookshelf files. |

## What would change it

- An engine that reads Arrow natively, or a link slow enough that compression pays for its time, would make an Arrow IPC column (one array per file, same names and hashes) the better form.
- A part much larger than memory would need columns read in pieces; today every reader needs the whole column.
- A placer that needs per-pin data beyond the offset (a layer, a direction) gets a new optional column, which is a format change of the netlist part.

## Extension points

| Point | Where | What it takes |
|---|---|---|
| A column | `NETLIST_COLUMNS`, `FLOORPLAN_COLUMNS`, `RESULT_COLUMNS` and the format page | Name, dtype, required or with companions, and its length from the counts. |
| A part | a module like `netlist.rs` with a writer, a reader and its column table | Its own `format` and version, and the hashes of the parts it belongs to. |
| A dtype | `Dtype` in `column.rs` | A `bytemuck::Pod` type and its name. |
