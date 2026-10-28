# sc-io

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the readers and writers for external formats: the Liberty reader (`liberty/`), the LEF reader (`lef/`), the Verilog reader, loader and writer (`verilog/`), the DEF reader, loader and writer (`def/`), the SDC reader (`sdc/`), the Bookshelf reader, masters, loader and writer (`bookshelf/`), the SPEF writer (`spef/`, write only), the step-counted wildcard matcher shared with the timer (`glob.rs`, `*` plus one single-character wildcard: `?` in SDC, `%` in DEF), spans (`span.rs`), number parsing (`num.rs`), the construct tables and coverage report (`coverage.rs`) and the codes (`codes.rs`).

- Depends on `sc-api`, `sc-core`, `sc-db`, `serde_json` and `winnow`. Loaders write into the database through `Txn`.
- Codes use the prefixes `BKS`, `DEF`, `IO`, `LEF`, `LIB`, `SDC`, `SPF` and `VLG`, in `CODES`.
- The `testing` feature exposes `testdata` and `fuzz` to other crates' tests.
- `sc-core` with `work-count` is a dev-dependency for the step-count test in `bookshelf/load.rs`. Product builds never enable it.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every reader has an inventory of its published reference. Every construct of it is in the construct table (`bookshelf/constructs.rs`, `def/constructs.rs`, `lef/constructs.rs`, `liberty/constructs.rs`, `sdc/constructs.rs`, `verilog/constructs.rs`) as supported, ignored with a note, or error. Inventories are `data/bookshelf-inventory.tsv`, `data/def-inventory.tsv`, `data/lef-inventory.tsv`, `data/liberty-inventory.tsv`, `data/sdc-inventory.tsv` and `data/verilog-inventory.tsv`. Liberty cites suite R-2020.09 (Reference Manual and User Guide Volume 1) and the three CCS characterization guides by printed page and section heading; a physical library file (User Guide Volume 2, `phys_library`) is rejected with `LIB0010` and not inventoried, apart from the two `top` rows that name its first group; Verilog cites IEEE Std 1800-2023 by clause and printed page, and lists all 248 reserved keywords of Annex B and the compiler directives of clause 22. SDC cites the SDC 2.2 application note by printed page and table, and has a row for every command of Tables 1 to 3 and of the SDC Syntax appendix with every argument the appendix lists. Rows the note does not list are `extra` entries with a reason.
- `tests/keywords.rs` and `cargo xtask coverage` check that inventory entries and construct rows match in both directions. When local copies of the Liberty references exist (`SC_LIBERTY_REFS`, or `.scratch/refs/liberty` of a parent directory), `tests/keywords.rs` also checks that every UG1, UG2 (`top`), CCST, CCSN and CCSP row cites a page that holds its name and a heading of the document.
- Ignored and unknown constructs give folded diagnostics, one per construct with a count (`BKS0003`, `BKS0004`, `DEF0003`, `DEF0004`, `LEF0003`, `LEF0004`, `LIB0005`, `LIB0006`).
- SDC: a skipped construct that changes no timing result, only adds pessimism or is not a timing check is a folded note (`SDC0003`). One that the timing spec accepts, an issue tracks and that can leave timing optimistic is a folded warning that names its issue (`SDC0015`, `Support::Warned`). Any other construct that can make timing optimistic or let a violation go unreported is an error, and so is Tcl beyond the subset (#141): never evaluate it to a nearby value. Limits on nesting, lists and variable expansion give `SDC0009`. The constraint model holds no current instance and no hierarchy separator, so the reader rewrites names to the model's form (levels joined by `/`, from the top) and gives `SDC0016` for an object it cannot resolve relative to the current instance and `SDC0017` for a name the separator makes ambiguous (see `sdc-reader.md`).
- Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets.
- Nesting is capped at `MAX_DEPTH`; deeper input gives `LIB0002`.

## Recurring mistakes

- Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite. A value not given is stored as `None`, or as a published default with a note.
- If the published reference is not available locally, write nothing from memory. Open an issue for the gap.
- Diagnostics carry codes and spans, and notes are folded.
- A loader runs every check before its first `Txn` call; on error the caller drops the transaction.
- A writer states its round-trip guarantee and lists the supported constructs it emits (`WRITTEN`); a test checks the list.
- The DEF writer's folded notes are `DEF0211`, `DEF0212`, `DEF0215` and `DEF0216`: what DEF cannot carry (constant nets without connections, bus declarations, the 6.0 pin split and the shape of an unplaced 6.0 pin). The database stores (0, 0) with `N` for an unplaced object and no step for a one-site row, so those need no note. Writing 5.8 and reading it back gives an equal design; 6.0 does so only for pins at orientation `N` with a shape from (0, 0) (see `def-import.md`).
- There is no SPEF reader because IEEE Std 1481 is not held, so `spef/` has no inventory and no coverage entry. Its syntax follows the OpenROAD writers (`design/formats-and-io/spef-writer.md` names the files and functions); write only constructs they emit, and add a construct only after finding it in them. `SPF0001` is a name that cannot be written, `SPF0002` a value that is not finite, `SPF0003` a repeated net name, `SPF0004` a capacitor or resistor node that is not in the net, `SPF0005` a pin whose text equals an internal node, `SPF0006` a value outside the written range; every input is checked before anything is written. The `*D_NET` total is the sum of the capacitors, never a caller value. The round trip is checked against OpenSTA by `cargo xtask bench spef-roundtrip`, not in CI.
- Design pages: `spef-writer.md`, `names-and-buses.md`, `verilog-netlists.md`, `sdc-reader.md`, `constraint-model.md`, `bookshelf-masters.md`, `def-import.md`.
- A `Tally` lists at most `MAX_DISTINCT` (1024) distinct (context, name) pairs per file, in order of first sight; later new pairs fold into one `IO0003` warning with their count. Keep it: a hostile file must not grow the tally or the output without bound.
