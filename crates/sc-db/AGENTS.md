# sc-db

## Purpose

Layer 1, see `xtask/layers.toml`; may use `sc-mmap`, its same-layer exception. Owns the design database: chunked copy-on-write columns, tables, transactions (`Txn`), snapshots, the undo journal, compaction, the checkpoint format (`checkpoint/`) and the compiled library model and `.sclib` format (`library/`).

- Codes use the prefixes `DB` and `SCL`, in `CODES` and `library::format::CODES`.
- Design pages: `names-and-buses.md`, `instance-pin-lists.md`, `route-segments.md`, `library-sets.md`.

## Invariants

- Only `Txn` changes a design. A commit publishes one epoch and one journal group.
- IDs are not reused until compaction. Compaction renumbers rows, resets `HighWater` and bumps `generation`.
- `SCHEMA_VERSION` is 1 (`checkpoint/format.rs`). While the format is unstable, a new section changes the golden bytes and `SCHEMA_VERSION` stays 1 (owner's decision); `migrate.rs` documents how a later bump works. A test asserts `MIGRATIONS.len() == SCHEMA_VERSION - 1`.
- Checkpoint bytes are canonical. The `GOLDEN` hashes in `checkpoint/writer.rs` and `checkpoint/hash.rs` pin them.
- `Design::content_eq` sees every column. `content_eq_sees_every_column` in `design.rs` has one edit per column.
- Compaction (`compact.rs`) carries and remaps every table. The `compact_remaps_*` tests cover them.
- Table columns do not hold `Option<Id>`. An optional reference is a sentinel (`u32::MAX`, such as `NO_NET`, `NO_LAYER`).
- Malformed checkpoint values are `DB0106`, naming the section.

## Recurring mistakes

- A new checkpoint section updates `GOLDEN`, the `HighWater` fields and the manifest in the same commit, and adds a `SectionDoc` to `SECTIONS`.
- Test offsets into checkpoint bytes derive from `size_of::<HighWater>()`, not from a literal.
- Every new column gets one edit in `content_eq_sees_every_column`, and compaction carries and remaps the new table.
- Loaders check range before liveness. Add a `crafted_*_rejected` test with a value that fails.
- A failed load or command leaves the design untouched. Checks run before the first `Txn` call; on `Err` drop the transaction, never commit. Tests assert the epoch and undo, not only `content_eq`.
- On `Txn::design()`, looking up a name interned in the open transaction can panic (#140). Use `Db::name`.
- Fits and queries use `libm`, so they give the same bits on every host.
