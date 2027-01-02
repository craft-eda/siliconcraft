# sc-blif

## Purpose

Layer 1, see `xtask/layers.toml`. Reads the Berkeley Logic Interchange Format (BLIF, July 28, 1992): the model (`model.rs`: `Blif`, `Model`, `Node`, `Latch`), the reader (`read.rs`), the conversion of a combinational model to an `craft_aiger::Aig` (`aig.rs`, `to_aig`: balanced OR of balanced ANDs per cover, structural hashing, nodes in dependency order found without recursion) and the construct table (`constructs.rs`). It knows no Bit IR and no database: `craft-bit` turns the AIG into a module (`aig_to_module`).

- Depends on `craft-api` and `craft-aiger`; `proptest` is a dev-dependency.
- Codes use the prefix `BLF` (`BLF0001` to `BLF0015` errors, `BLF0101` and `BLF0102` notes), in `CODES` (`src/codes.rs`).
- The BLIF inventory is `data/blif-inventory.tsv`; `cargo xtask coverage` checks it against `src/constructs.rs`. Rows of version `extra` are commands that files of lsils/benchmarks have and the reference does not show; the file that has them is named in the row.
- Test: `./dev cargo nextest run -p sc-blif`.

## Invariants

- The reader allocates by the bytes of the input (words, rows, signals), never by a number that the file states, never recurses and never panics on file content (a property test feeds it random bytes and random lines).
- Every construct is supported, ignored with a note (`BLF0101`, folded, with its count) or an error. A command that is none of them is `BLF0003`.
- Only the first model is returned (`BLF0102`). `.subckt`, `.gate`, `.mlatch` and `.search` are errors (`BLF0002`).

## Recurring mistakes

- A command of a real file that the table lacks gets a row in the table and the inventory, never a quiet skip.
