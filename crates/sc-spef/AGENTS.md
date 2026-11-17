# sc-spef

## Purpose

Layer 1, see `xtask/layers.toml`. The SPEF model (`model.rs`: header, nets, connections, ground and coupling capacitors, resistors) and the SPEF writer (`write.rs`), without the database.

- Depends on `sc-api` only; never on `sc-db`. Users convert their own data to the model.
- Units inside the model: fF, kOhm, um. The writer writes `PS`, `FF` and `KOHM`.
- Codes keep the prefix `SPF` (`codes.rs`).
- Test: `nix develop -c cargo nextest run -p sc-spef`.

## Invariants

- The output is deterministic: no clock, no hash order, floats written exactly, `-0.0` written as `0`.
- Nothing is written when a name or value cannot be written.
- The `*D_NET` total is the sum of all capacitors of the net (ground and coupling), in order.

## Recurring mistakes

- A new construct the writer emits goes in `WRITTEN` and in a test that checks the list against the output.
- A new failure is a new code, never a wider explanation of an old one.
