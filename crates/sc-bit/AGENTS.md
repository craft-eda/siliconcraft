# sc-bit

## Purpose

Layer 1, see `xtask/layers.toml`; may use `sc-aiger`, `sc-db` and `sc-irtext`, its same-layer exceptions. Owns the Bit IR, the bit-level circuit of synthesis (an XAG with complemented edges): the model (`ir.rs`, `kind.rs`, `lit.rs`, `ids.rs`), cut point types and the `is_cut_point` predicate (`cut.rs`) and pairing keys by name (`names.rs`), the checkpoint extension (`ext.rs`, value `BIT`), the verifier (`verify.rs`), the text form (`text/`, on the `sc-irtext` toolkit) and the conversion between AIGs and modules (`aiger/convert.rs`) with optimisation job export and splice (`aiger/sidecar.rs`). AIGER reading and writing is the crate `sc-aiger`; `aiger/mod.rs` re-exports it, so `sc_bit::aiger::read` and the model types keep their path.

- Depends on `sc-aiger`, `sc-api`, `sc-core`, `sc-db`, `sc-irtext` and `serde_json`; `sc-alloc-probe` is a dev-dependency. The `testing` feature exposes `fuzz` (`aiger`, `text`, `SEEDS_AIGER`, `SEEDS_TEXT`) to other crates' tests.
- Codes use the prefix `BIT`, in `CODES` (`src/codes.rs`); the AIGER reader and writer codes (`BIT0201` to `BIT0214`, `BIT0301`, `BIT0304`, `BIT0305`) are in `sc-aiger`.
- Design page: `design/frontend-and-synthesis/bit-ir.mdx`.
- Test: `nix develop -c cargo nextest run -p sc-bit`.

## Invariants

- The IR is strictly 2-state. A node count at or above `MAX_NODES` is `BIT0002`, and the loader rejects it too.
- Fanins of AND and XOR nodes stay sorted. `set_fanin`, `replace_uses`, `replace_uses_many` and `resolve_placeholders` keep that.
- `resolve_placeholders_since(mark, pairs)` scans only rows added since `mark()`; its precondition is that every placeholder's module was added after the mark (`BIT0114` otherwise). Rows are append-only and `check_lit` keeps uses in the module, which is why that is enough. Do not scan the whole design per module (root Scale rule).
- `nodes_of`, `ports_of`, `cells_of`, `insts_of` and `tris_of` read the per-module row lists (`ModRows` in `ir.rs`), so their cost follows the rows of the module, not the design. The lists are derived, never stored: `from_tables` builds them for the loader and every builder that pushes a row with a module appends to them. Rows are never removed or moved, and a kill only clears `alive`, so the lists hold dead rows and the queries filter them. A new table with a module column, or a new builder, keeps its list. Tests: `per_module_rows_follow_appends_kills_and_loads`, `per_module_queries_visit_the_rows_of_their_module_only` (the `rows_visited` counter of the test build).
- A region tag changes only through `clear_dp_region` and `merge_dp_region`. `retag` counts and changes dead rows too.
- The AIGER reader (`sc-aiger`) allocates by input size, never by header counts. `tests/alloc.rs` asserts this with `sc-alloc-probe`.
- `export_job` and `splice_job` mark nodes in sets keyed by node id (membership only, never iterated), sized by the nodes they visit, never by the design's node count; `tests/job_alloc.rs` asserts this. The loop check of `validate` still walks the whole fanin below the job inputs.
- Verifier diagnostics are sorted by code, then by kind of object.
- The text printer is canonical: only the canonical form parses back. The text reader builds rows with the unchecked `raw_*` builders of `ir.rs` and leaves every rule to the verifier; it never panics, never allocates by a number in the text (`tests/text_alloc.rs`) and creates regions in the transaction only after the verifier passes. Text codes are `BIT0601` to `BIT0607`.
- `kill_node` removes one node and refuses a node that another live row reads, so a cycle of registers cannot go; `kill_nodes` removes a set in one scan of the live rows (rows of the set do not count as users of each other) and changes nothing on error (`BIT0004` a node listed twice, `BIT0005` a node of a kind it cannot remove, `BIT0001` a user outside the set). `unread_nodes` lists the live gates and registers that no port bit, instance input, cell input or tri-state pin reaches; it is one marking pass with an explicit stack, linear in the size of the value. `unread_nodes_with_roots` counts given nodes as read too. All three return `BIT0101` for a literal of a node that does not exist instead of panicking. Use these two for a removal pass; never loop over `kill_node`.
- Every sequential element has a name, unique in its module (`BIT0403`); so has every fixed cell and instance (`BIT0404`), and the master pins of a fixed cell are distinct (`BIT0405`). A fixed cell keeps its pins by master pin index; `bit.cell_pins.master_pin` holds the rows of the fixed cells in cell order and the loader checks its length without allocating by a count.
- Origin (`origin` columns of nodes, cells and instances, `bit.modules.scopes`): an origin is a row of a scope tree that the caller owns; the Bit IR checks it against the scope count of the module only (`BIT0115`). The outputs of a cell or instance store 0 and read the origin of their row (`node_origin`), so the setters have one place to write. New rows start in scope 0. `splice_job_scoped` carries origins by the rule on the design page; its tables are sized by the job (`old_by_ops`, `votes`, `roots`). `origin.rs` holds the one tie-break (`pick_origin`, `lca`).

## Recurring mistakes

- A new node kind or section needs a row in the `design/frontend-and-synthesis/bit-ir.mdx` tables, a verifier rule, a case in the round-trip tests, a line in the text form (printer, reader, a seed in `fuzz::SEEDS_TEXT` and the grammar on the design page).
