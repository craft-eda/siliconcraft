# sc-stil

## Purpose

Layer 1, see `xtask/layers.toml`. The model of a STIL test protocol (`model.rs`: signals, timing, scan chains, macros and procedures) and the STIL writer (`write.rs`), without the database. A test-only parser of the written subset (`testing.rs`) is behind the feature `testing`.

- No dependencies; never on `sc-db`, `sc-dft` or `sc-app`. `sc-dft` maps its scan record to the model (`sc-dft/src/stil.rs`).
- Units inside the model: picoseconds. The writer writes `ns` when exact and `ps` otherwise.
- The writer cannot fail. It writes what the model holds; the caller makes the model consistent. The test parser checks the consistency of what it reads (groups, chain lengths).
- Each block of the writer names the standard it follows (IEEE Std 1450-1999 or its extension 1450.1-2005). A statement that is not in 1450-1999 is marked 1450.1. No clause number is written that was not read in the standard text.
- No STIL crate on crates.io fits (see the design page `design/frontend-and-synthesis/scan-insertion`), so the writer and the test parser are ours.
- Test: `nix develop -c cargo nextest run -p sc-stil`.

## Invariants

- The output is deterministic: no clock, no hash order. Signals, chains, blocks, assignments and groups are written in name order; cells and vectors keep their order.
- A time is written exactly. A name is always quoted.
- The test parser reads exactly the subset the writer writes and refuses everything else with the token.

## Recurring mistakes

- A new statement in the writer needs its standard in the module table of `write.rs`, a parser case in `testing.rs` and a round-trip test.
