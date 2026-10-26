# sc-mmap

## Purpose

Layer 1. Owns read-only memory-mapped file access. It holds the only `unsafe` block in the workspace (`Mmap::map` in `src/lib.rs`).

- Depends only on `memmap2` and `tempfile`. May not depend on any workspace crate.
- Same layer as `sc-db`, which uses it for checkpoint and library reads.

## Invariants

- The crate has two constructors, and each rules out a file shrinking under a live mapping: `Mapped::copy_of` maps a private unlinked copy; `Mapped::owned` maps a file this process wrote through `OwnedWriter`.
- `OwnedFile` has no public constructor other than `OwnedWriter::finish`, so `Mapped::owned` cannot point at a file we did not write.
- Owned files live in a directory no other process writes. Callers outside that contract use `Mapped::copy_of`.
- The lint table equals the workspace table, except `unsafe_code` is `deny` and three unsafe lints are added. `cargo xtask ci` checks this (`xtask/src/lints.rs`).
- No other crate may use `unsafe`. The workspace sets `unsafe_code = "forbid"`.

## Recurring mistakes

- Do not add a second `unsafe` block or a third constructor without updating the audit in the crate docs and the lint check.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-mmap`
- Full gate: `nix develop -c cargo xtask ci`
