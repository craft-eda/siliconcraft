# craft-mmap

## Purpose

Layer 1, see `xtask/layers.toml`. Owns read-only memory-mapped file access. Its `unsafe` blocks, all in `src/lib.rs`, are the `Mmap::map` call, the advice that drops the pages of a mapped range, and `mi_collect` with the `mimalloc` feature; the crates that may hold `unsafe` are listed in `xtask/src/lints.rs`.

- Depends on `memmap2` and `tempfile`, and on `libmimalloc-sys` with the `mimalloc` feature. It uses no workspace crate.
- `give_back_free_memory` returns the allocator's free pages to the system: `mi_collect(true)` with the `mimalloc` feature (without `force` it leaves most free pages held), which the binaries that use mimalloc turn on; nothing without it. The step runner in `sc-app` calls it at the end of each step.
- `craft-db` uses it for checkpoint reads and writes.

## Invariants

- Two constructors, and each rules out a file shrinking under a live mapping: `Mapped::copy_of` maps a private unlinked copy; `Mapped::owned` maps a file this process wrote through `OwnedWriter`.
- `OwnedFile` comes only from `OwnedWriter::finish` or `finish_noclobber`, including the latter's owner on a post-publication directory-sync error. `Mapped::owned` cannot point at a file we did not write. A no-clobber collision owns no destination.
- Owned files live in a directory no other process writes. Other callers use `Mapped::copy_of`.
- The lint table equals the workspace table, except `unsafe_code` is `deny` and three unsafe lints are added. `xtask/src/lints.rs` checks this in the gate.
- The workspace sets `unsafe_code = "forbid"`. The other crates with the exception are `craft-alloc-probe` and `sc-gpu`.

## Recurring mistakes

- Do not add an `unsafe` block or a constructor without updating the audit in the crate docs and the lint check.
