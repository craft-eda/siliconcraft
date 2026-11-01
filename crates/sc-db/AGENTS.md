# sc-db

## Purpose

Layer 1, see `xtask/layers.toml`; may use `sc-mmap`, its same-layer exception. Owns the design database: chunked copy-on-write columns, tables, transactions (`Txn`), snapshots, the undo journal, compaction, the checkpoint format (`checkpoint/`) and the compiled library model and `.sclib` format (`library/`), the constraint model (`constraints.rs`), the flat reading of a uniquified hierarchy (`hier.rs`: module path prefixes and joined nets, shared by placement and timing), and the flat netlist with its recorded hierarchy (`flatten.rs`: `flatten`, `unflatten`, `set_keep`; `hierarchy.rs`: the `hier` extension, `HierRecord`). Also owns `Csr`, the single CSR table type, which `sc-kernel` re-exports and builds in parallel with `csr_from_pairs`.

- Codes use the prefixes `DB` and `SCL`, in `CODES` and `library::format::CODES`. `DB0014` is a constraint that breaks a rule (`DbError::BadConstraint`).
- Design pages: `design/platform/hierarchy-record.md`, `design/platform/names-and-buses.mdx`, `design/platform/instance-pin-lists.mdx`, `design/platform/route-segments.mdx`, `design/library-and-delay/library-sets.md`, `design/timing/constraint-model.md`.

## Invariants

- Only `Txn` changes a design. A commit publishes one epoch and one journal group.
- Every epoch that a commit, undo or redo publishes enters the change log of `Db::changes_since` with its dirty set. A new way to publish an epoch either logs its dirty set or starts the log again (`restart_log`), as compaction, `start_step` and a checkpoint load do; otherwise an incremental reader misses a change.
- IDs are not reused until compaction. Compaction renumbers rows, resets `HighWater` and bumps `generation`.
- `SCHEMA_VERSION` is 1 (`checkpoint/format.rs`). While the format is unstable, a new section changes the golden bytes and `SCHEMA_VERSION` stays 1; `migrate.rs` documents how a later bump works. A test asserts `MIGRATIONS.len() == SCHEMA_VERSION - 1`.
- Checkpoint bytes are canonical. The `GOLDEN` hashes in `checkpoint/writer.rs` and `checkpoint/hash.rs` pin them.
- `Design::content_eq` sees every column. `content_eq_sees_every_column` in `design.rs` has one edit per column.
- Compaction (`compact.rs`) carries and remaps every table. The `compact_remaps_*` tests cover them.
- A table column holds `Option<Id>` for a per-row optional value that the checkpoint stores as `u32::MAX` for none: `InstTable.dp_region`, `PinTable.net`, `NetTable.constant`. A column of the older tables, and any reference in a table that other code indexes by, is a sentinel (`u32::MAX`, such as `NO_NET`, `NO_LAYER`). A new optional value picks the `Option` form unless it needs a sentinel for that reason.
- An unplaced instance or I/O pin stores (0, 0) with `N`, and a row of one site stores the step (0, 0) (`canonical_place`, `canonical_step` in `tables.rs`). `Txn::place`, `place_io_pin`, `add_row` and `replace_place_columns` set them, so `content_eq` and the bytes do not depend on them. The checkpoint reader rejects another value in those columns, dead rows included, as `DB0106` naming the column. New code that writes these columns directly goes through the same functions.
- Malformed checkpoint values are `DB0106`, naming the section.
- The route tables (`route_tables.rs`): `SegTable` (paths, `RECT` rectangles and `VIRTUAL` connections, with extension, kind, status and shape columns), `ViaTable`, `ViaDefTable` and `GcellGridTable`. A segment extension of `None` is the DEF default and is stored as `i32::MIN`. A fixed via definition stores the canonical parameters (`NO_PARAMS`), which the reader checks; its rectangles are one pool section with a count per definition (`checkpoint/route_sections.rs`). New route rules are `DB0035`, a via definition in use `DB0036`, an unknown library via `DB0037`; the older segment rules stay `DB0011`.
- `Txn::add_constraints` checks every command before it changes anything, sets `Constraint::file` itself, and stores `-0.0` as `0.0`. Constraint numbers are finite and spans do not end before they start, in the call and in the checkpoint reader.
- The checkpoint section `constraints.bytes` starts with the `FORMAT` byte (`constraints.rs`), then postcard bytes that must be canonical. A change of the layout of an existing field or variant bumps `FORMAT`.
- The recorded hierarchy is the extension `hier` (one section `hier.record`: format byte 1, then canonical postcard bytes). It names objects by flat name, never by row, so compaction does not touch it; a change of the layout of an existing field bumps its `FORMAT`. Flat cells and nets are named `path/local`; `HierRecord::scope_of` finds the scope by the longest recorded prefix.
- `flatten` runs every check (`DB0023`, `DB0024`, `DB0029`, `DB0030`, `DB0032`) before its first `Txn` call. Instances of kept definitions are never expanded; a design that has a tree is flattened again, the new scopes appended. `Txn::delete_modules` is one pass per table; it refuses the top module and a module an outside instance uses (`DB0022`). Every pass over a whole table in `flatten.rs` and `uniquify::Index` goes through `flatten::rows`, which tests count: a loop per module over a table fails `flatten_and_unflatten_scan_each_table_once_whatever_the_number_of_kept_modules`.
- The record keeps the tree in an `Arc` and the markers apart; a marker call copies the markers only and the checkpoint bytes are made in `Extension::sections`. A net row stores the row of its representative, not a flat name; a new field that repeats a flat name is a regression (`markers_change_without_copying_the_tree`).
- `view.rs` is the one text view of a design's modules (ports, buses, nets with bit and constant, instances with masters and pins); tests that compare designs, in this crate and in `sc-app`, use it. A name and a bit are written apart (`a#1` against the scalar `a[1]`).
- A second `flatten` maps the pins of an expanded cell to the names of the scope above (`pin_locals`), never to the flat name; the instances of a parent keep their order by `before_cells` and `seq`.
- `unflatten` reads the flat design as it is. Scopes with equal contents share a module; unequal scopes of one module are `<module>_<k>`. It never invents a connection: a cell on a net its scope does not name is `DB0026`.
- `Txn::guard_module` refuses logical edits inside every module a MIB reaches (`DB0021`; the set `guarded` of the record, computed by `set_keep` and `uniquify`): `add_inst`, `set_master`, `delete_inst`, `connect`, `add_pin_bit`, `add_net_bit`, `set_net_constant`, `add_port`, `connect_port`, `delete_port`, `add_bus`, `delete_bus`. A new editing call for netlist objects calls it too. `uniquify` runs with the guard off and computes the set again at its end.

## Recurring mistakes

- A new checkpoint section updates `GOLDEN`, the `HighWater` fields and the manifest in the same commit, and adds a `SectionDoc` to `SECTIONS`.
- Test offsets into checkpoint bytes derive from `size_of::<HighWater>()`, not from a literal.
- Every new column gets one edit in `content_eq_sees_every_column`, and compaction carries and remaps the new table.
- Loaders check range before liveness. Add a `crafted_*_rejected` test with a value that fails.
- A failed load or command leaves the design untouched. Checks run before the first `Txn` call; on `Err` drop the transaction, never commit. Tests assert the epoch and undo, not only `content_eq`.
- A `Txn` interns names only through `Txn::intern`, which refreshes `Txn::design().names`. A direct `db.intern` leaves the transaction view without the name and a lookup on it panics.
- A new `Cmd` variant goes last, gets a row in `every_variant_golden_bytes` and updates the goldens in the same commit.
- `RegionKind` is stored as a code in the checkpoint: `Fence` 0, `Guide` 1, `Plain` 2, `Inclusive` 3. `Inclusive` means its groups must be inside and other instances may be too (a DEF region with no `TYPE`). `Plain` has no placement rule and cannot be written to DEF. A new variant gets the next code; codes are never renumbered.
- `Library.route` (vias, via rules and layer routing rules, `library/route.rs`) is the last field of `Library`, and `MasterPin.thresholds` of `MasterPin`. `Library::validate` checks the route data: layer and via references in range, `route.layers` empty or one entry per layer, finite areas and densities, spacing tables of the right shape (`SCL0007`, `SCL0008`). `Library::validate` checks percentages in (0, 100), lower slew threshold below upper and derate in (0, 1] as `SCL0009`, and an unordered pair as `SCL0010`.
- Fits and queries use `libm`, so they give the same bits on every host.
