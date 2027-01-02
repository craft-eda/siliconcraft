# sc-spef

## Purpose

Layer 1, see `xtask/layers.toml`. The SPEF model (`model.rs`: header, nets, connections, ground and coupling capacitors, resistors), the SPEF writer (`write.rs`) and the SPEF reader (`read.rs`), without the database.

- Depends on `craft-api` only; never on `craft-db`. Users convert their own data to the model.
- Units inside the model: fF, kOhm, um. The writer writes `PS`, `FF` and `KOHM`.
- Codes keep the prefix `SPF` (`codes.rs`): `SPF00xx` for the writer, `SPF01xx` for the reader.
- The reader takes the class of each keyword from `CONSTRUCTS` (`constructs.rs`); `data/spef-inventory.tsv` lists the tokens and sections of the `OpenSTA` grammar. A new keyword needs a row and an inventory line.
- `fuzz::spef` reads, writes and reads back; keep it equal to the model read first (header and nets; `Spef::bus_delimiter` is the pair of the file read, and the writer always writes `[ ]`).
- Test: `./dev cargo nextest run -p sc-spef`.

## Invariants

- The output is deterministic: no clock, no hash order, floats written exactly, `-0.0` written as `0`.
- Nothing is written when a name or value cannot be written. `NetWriter` checks a net when it gives its text, so its user writes to a temporary file (`sc_cmd_io::write_spef_nets`). Its text is that of `write_spef_string`, by the same functions; keep it so.
- The reader never panics on file content and never allocates by a number read from the file.
- The `*D_NET` total is the sum of all capacitors of the net (ground and coupling), in order.

## Recurring mistakes

- A new construct the writer emits goes in `WRITTEN` and in a test that checks the list against the output.
- A new failure is a new code, never a wider explanation of an old one.
