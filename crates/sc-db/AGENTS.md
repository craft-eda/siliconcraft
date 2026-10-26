# sc-db

## Purpose

Layer 1. Owns the design database: chunked copy-on-write columns, tables, transactions (`Txn`), snapshots, the undo journal, compaction, the checkpoint format (`checkpoint/`) and the compiled library model and `.sclib` format (`library/`).

- May depend on `sc-core`, `sc-api` and `sc-mmap` (same layer, listed in `xtask/layers.toml`).
- May not depend on `sc-io`, `sc-kernel`, `sc-libbuild`, `sc-app` or `sc-cli`.
- Its codes use the prefixes `DB` and `SCL` and are in `CODES` and `library::format::CODES`.

## Invariants

- Only `Txn` changes a design, and a commit publishes one epoch and one journal group. IDs are never reused (`HighWater` only grows).
- `SCHEMA_VERSION` is 1 and stays 1 (`checkpoint/format.rs`). `migrate.rs` has a test that `MIGRATIONS.len() == SCHEMA_VERSION - 1`.
- Checkpoint bytes are canonical. The `GOLDEN` hashes in `checkpoint/writer.rs` and `checkpoint/hash.rs` pin them.
- `Design::content_eq` sees every column. `content_eq_sees_every_column` in `design.rs` has one edit per column.
- Compaction (`compact.rs`) carries and remaps every table. The `compact_remaps_*` tests cover them.
- Explanations of `DB` codes end with `Severity: <error|warning|note>.` Codes are registered in `CODES`. `xtask/src/codes.rs` checks the prefixes, the severity and that each code is registered once.
- Optional references in columns are sentinels (`u32::MAX`, such as `NO_NET`, `NO_LAYER`), not `Option`.

## Recurring mistakes

- A new checkpoint section updates `GOLDEN`, the `HighWater` fields and the manifest in the same commit. It adds a `SectionDoc` to `SECTIONS`. Do not bump `SCHEMA_VERSION`.
- Test offsets into checkpoint bytes derive from `size_of::<HighWater>()`, not from a literal.
- Every new column gets one edit in `content_eq_sees_every_column`, and compaction carries and remaps the new table.
- Readers and checkpoint loaders never panic on file content and never allocate by a count read from the file. They check range before liveness and reject crafted values with `DB0106`, naming the section. Add a `crafted_*_rejected` test with a value that fails.
- One meaning per diagnostic code. Never widen an explanation to cover a new case; add a code.
- A failed load or command leaves the design untouched. Checks run before the first `Txn` call; on `Err` drop the transaction, never commit. Tests assert the epoch and undo, not only `content_eq`.
- `Txn::design()` names are stale until commit (#140). Read names interned in the same transaction from the `Db` (`Db::name`).
- IDs are plain `u32` newtypes; no `Option` in columns.
- Determinism: no `HashMap` iteration order in any output, IDs in creation order, floats written exactly, `-0.0` normalised, canonical encodings only. Fits and queries use `libm` so they give the same bits on every host.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation. Assert codes and message details.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-db`
- Full gate: `nix develop -c cargo xtask ci`
