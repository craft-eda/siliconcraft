# sc-bundle

## Purpose

Layer 1, see `xtask/layers.toml`. The placement bundle: a library-free exchange of a placement problem and its result. Three parts, each a JSON manifest plus raw little-endian column files: netlist (`netlist.rs`, `sc.place.netlist` v1), floorplan (`floorplan.rs`, `sc.place.floorplan` v1), result (`result.rs`, `sc.place.result` v1). Column files with their streamed writer and checked reader (`column.rs`), manifest read and write (`manifest.rs`), codes `BND0001` to `BND0018` (`codes.rs`).

- Depends on `craft-api` (the diagnostic type), `craft-core` (`geom::Orient`; `digest` for the hex form of a hash; `names::plain_file_name`), `blake3` (with `rayon`), `bytemuck`, `rayon`, `serde` and `serde_json`. No database.
- Columns are read into owned vectors, not mapped: `craft-mmap` maps a private copy for a file another process may touch, which costs the same as the read, and the bundle files are written by other processes.
- Format pages: `formats/placement-bundle.md`. Design page: `design/placement/placement-bundle.md`.
- Test: `./dev cargo nextest run -p sc-bundle`.

## Invariants

- `NetlistHeader::read`, `Floorplan::read_info` and `PlaceResult::read_info` read and check a manifest without its columns; `NetlistHeader::read_nodes` reads the node columns alone. `Netlist::open` is the header plus all columns.
- A reader checks every column before use: dtype, manifest length against the part counts, file size equal to length times element size, then the blake3 hash. A file must be a regular file (`BND0017`) before it is opened. The allocation is the size of the file on disk, checked against the manifest and the part counts first; the reader trusts the folder to be the size its user means to open (a caller reads the header and checks the counts against its own limit). Nothing past the end of a file is read. A manifest is at most `MANIFEST_CAP` bytes.
- The netlist columns, the six node columns of the floorplan and the two result columns are read at once (`rayon::join`); the other floorplan columns follow one after the other. Each hash runs on all threads; an error is that of the first column in a fixed order, and a value check names the first bad entry (`position_first`), so diagnostics do not depend on the thread count. The memory of an open part is its columns.
- References and ranges are checked on open: CSR starts (from 0, never decreasing, ending at their count), pin nodes, clusters, kinds, fixed and anchor flags, box sets, blocks and their parent chains, orientation codes, node sizes, box columns, net weights and caps; the die, the rows and the block table of the manifest. Fields that may be `null` are required (`required` in `floorplan.rs`).
- Writers write each file under a temporary name, sync it and rename it after the declared count is met; a `ColumnWriter` dropped before `finish` removes its temporary file. The manifest is written last, by rename. Writers do not re-read.
- Orientation is `craft_core::geom::Orient`; the code of `node_orient` is `orient_code` and `orient_of_code` (N 0, FN 1, FS 2, S 3, W 4, FW 5, E 6, FE 7). No second orientation type.
- Node order is the source order and the identity in every part.
- Counts: nodes fit `u32` (`pin_node`), pins and CSR starts are `u64`.
- One meaning per code; a new case gets a new code.

## Recurring mistakes

- Do not add a column without adding it to the column table of its part (`NETLIST_COLUMNS`, `FLOORPLAN_COLUMNS`, `RESULT_COLUMNS`) and to the format page; unknown columns are refused (`BND0012`).
- A manifest field change is a format change: the format page changes in the same commit.
