# sc-mmap

## Purpose

Layer 1, see `xtask/layers.toml`. Owns read-only memory-mapped file access. Its only `unsafe` block is the `Mmap::map` call in `src/lib.rs`; the crates that may hold `unsafe` are listed in `xtask/src/lints.rs`.

- Depends on `memmap2` and `tempfile` only. It uses no workspace crate.
- `sc-db` uses it for checkpoint reads and writes.

## Invariants

- Two constructors, and each rules out a file shrinking under a live mapping: `Mapped::copy_of` maps a private unlinked copy; `Mapped::owned` maps a file this process wrote through `OwnedWriter`.
- `OwnedFile` comes only from `OwnedWriter::finish` or `finish_noclobber`, including the latter's owner on a post-publication directory-sync error. `Mapped::owned` cannot point at a file we did not write. A no-clobber collision owns no destination.
- Owned files live in a directory no other process writes. Other callers use `Mapped::copy_of`.
- The lint table equals the workspace table, except `unsafe_code` is `deny` and three unsafe lints are added. `xtask/src/lints.rs` checks this in the gate.
- The workspace sets `unsafe_code = "forbid"`. The other crates with the exception are `sc-alloc-probe` and `sc-gpu`.

## Recurring mistakes

- Do not add a second `unsafe` block or a third constructor without updating the audit in the crate docs and the lint check.
