# sc-sdf

## Purpose

Layer 1, see `xtask/layers.toml`. The model of a Standard Delay Format file (`model.rs`: header, cells, delays, timing checks) and the SDF 3.0 writer (`write.rs`), without the database. A test-only parser of the written subset (`testing.rs`) is behind the feature `testing`.

- Depends on `sc-api` only (for the diagnostic codes); never on `sc-db`, `sc-timing` or `sc-app`. `sc-timing` maps the timer to the model.
- The standard is IEEE Std 1497-2001. Each construct of the model names its clause and printed page in its doc comment. No clause number is written that was not read in the standard text.
- Units inside the model: picoseconds for every delay and check value. The writer writes them in the unit of the header `TIMESCALE`, by moving the decimal point in the shortest exact text of the value, never by a float division.
- Names (instances, ports, cell types) and conditions are written as given: the caller escapes them as `io.write_verilog` does. The writer only checks that the text holds together (no unescaped white space or parenthesis in a name, balanced parentheses in a condition).
- The writer checks the whole model before it writes a byte and fails with a code `SDF000n` (`codes.rs`) on a value or a form the grammar cannot hold. It never repairs.
- `Writer` writes cell by cell for a caller that does not hold the model (`sc-timing` streams the cells of one wave at a time): each cell is checked before its first byte, and `SDF0005` and `SDF0008` are found as the cells come and at the end. `escape_name` is the one SDF identifier escape; callers use it, never their own.
- Test: `nix develop -c cargo nextest run -p sc-sdf`.

## Invariants

- The output is deterministic: no clock, no hash order, entries and cells in the order given, floats exact, `-0.0` written as `0`.
- A file holds single values or triples, never both (5.4.1, p. 24).
- The test parser reads exactly the subset the writer writes and refuses everything else with the token.

## Recurring mistakes

- A new construct in the writer needs its clause in the doc comment of the model, a parser case in `testing.rs` and a round-trip test.
- A new failure is a new code, never a wider explanation of an old one.
