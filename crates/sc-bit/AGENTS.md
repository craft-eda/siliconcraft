# sc-bit

## Purpose

Layer 1, see `xtask/layers.toml`; may use `sc-db`, its same-layer exception. Owns the Bit IR, the bit-level circuit of synthesis (an XAG with complemented edges): the model (`ir.rs`, `kind.rs`, `lit.rs`, `ids.rs`), cut point types and the `is_cut_point` predicate (`cut.rs`) and pairing keys by name (`names.rs`), the checkpoint extension (`ext.rs`, value `BIT`), the verifier (`verify.rs`) and AIGER 1.9 reading, writing and conversion (`aiger/`), with optimisation job export and splice (`aiger/sidecar.rs`).

- Depends on `sc-api`, `sc-core`, `sc-db` and `serde_json`; `sc-alloc-probe` is a dev-dependency. The `testing` feature exposes `fuzz` to other crates' tests.
- Codes use the prefix `BIT`, in `CODES` (`src/codes.rs`).
- Design page: `design/frontend-and-synthesis/bit-ir.mdx`. The AIGER inventory is `data/aiger-inventory.tsv`; `cargo xtask coverage` checks it against `aiger/constructs.rs`.
- Test: `nix develop -c cargo nextest run -p sc-bit`.

## Invariants

- The IR is strictly 2-state. A node count at or above `MAX_NODES` is `BIT0002`, and the loader rejects it too.
- Fanins of AND and XOR nodes stay sorted. `set_fanin`, `replace_uses` and `resolve_placeholders` keep that.
- A region tag changes only through `clear_dp_region` and `merge_dp_region`. `retag` counts and changes dead rows too.
- The AIGER reader is strict and allocates by input size, never by header counts. `tests/alloc.rs` asserts this with `sc-alloc-probe`. The writer is deterministic.
- Verifier diagnostics are sorted by code, then by kind of object.
- Every sequential element has a name, unique in its module (`BIT0403`); so has every fixed cell and instance (`BIT0404`), and the master pins of a fixed cell are distinct (`BIT0405`). A fixed cell keeps its pins by master pin index; `bit.cell_pins.master_pin` holds the rows of the fixed cells in cell order and the loader checks its length without allocating by a count.

## Recurring mistakes

- A new node kind or section needs a row in the `design/frontend-and-synthesis/bit-ir.mdx` tables, a verifier rule and a case in the round-trip tests.
- An AIGER construct that is not read gets a row in the construct table and the inventory, never a quiet drop.
