# sc-rcx-rules

## Purpose

Layer 1, see `xtask/layers.toml`. The reader of OpenRCX extraction rules files (pattern tables, `rcx_patterns.rules`) and the table lookup of the extractor, without the database.

- Depends on `sc-api` only; never on `sc-db`.
- Units inside the model: um, fF, kOhm. The conversion from the file is in the doc comment of `Row` and in `read.rs`.
- Codes keep the prefix `RCX` (`codes.rs`): `RCX01xx` for the reader.
- The reader takes the class of each keyword from `CONSTRUCTS` (`constructs.rs`); `data/rcx-inventory.tsv` lists the keywords and forms of the rules reader of OpenRCX with file and function. A new keyword needs a row and an inventory line.
- `Rules::lookup` follows `extDistRCTable::getComputeRC` and `extDistWidthRCTable::getWidthIndex` of OpenRCX; the differences are on the doc comment of `lookup`.
- Test: `nix develop -c cargo nextest run -p sc-rcx-rules`. The sky130hd test reads the file under `SC_ORFS`.

## Invariants

- The reader never panics on file content and never allocates by a number read from the file (`DIST count`, `WIDTH Table n entries` are hints).
- No silent defaults: a missing `LayerCount` is an error; an empty table is a note with its metal and context.
- The output is deterministic: tables in file order, no hash order.

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one.
- Test files are read unmodified; a gap in the reader is fixed in the reader.
