# Pinned fst-reader source

This directory is fst-reader 0.17.1 from the crates.io release archive:
<https://crates.io/api/v1/crates/fst-reader/0.17.1/download>.

- Archive SHA256: `a9875223756618df05c8e7aae5e6a704fab17940337eb5b2fb962ed03853b4ce`.
- Upstream commit: `209e9243a8de2cbfac735727d2f5eca667239ead`, as recorded in `.cargo_vcs_info.json`.
- Upstream source: <https://github.com/ekiwi/fst-reader/tree/209e9243a8de2cbfac735727d2f5eca667239ead>.
- License: BSD-3-Clause. The copyright lines of the source files and `LICENSE` are retained.
- The archive hash identifies the original archive, not this tree. This tree is a rewrite of the
  read path of the archive; the format decoding (block layout, varints, the value change chains,
  the packing types, the hierarchy entries) follows the upstream source.

## Why

`sc-wave` reads files of any origin, and a reader must never panic on file content, never
allocate by a count read from the file and never print. The upstream read path has `assert!`,
`todo!`, `unwrap`, unchecked indexing and arithmetic on file content, and allocations sized by
numbers in the file (`Vec::with_capacity(max_handle)`, `vec![0; uncompressed_length]`). A failed
allocation aborts the process, so a guard around the call cannot catch it.

## Local delta

Every item is a change to the read path. No format is added.

1. **API.** The file is described once by `FstMeta` (header, geometry, blackouts and data
   sections, no values and no time table) and the passes take it by reference with their own
   input, so many readers of one file run in parallel. `read_signals` takes signal indices and
   calls back with the index. The writer, all `#[cfg(test)]` code, `tests/`, `examples/` and the
   dev-dependencies are dropped. `thiserror` and `num_enum` are dropped; the errors are
   `ReaderError::{Io, Corrupt, Limit, Unsupported}` and the enums have `from_u8`.
2. **No panic.** Every `assert!`, `assert_eq!`, `debug_assert!` that checks file content,
   `todo!`, `unreachable!`, `unwrap`, slice index, subtraction and addition on file content is an
   error (`Corrupt` or `Limit`): the header length, the geometry, the blackout block, the time
   table, the chain tables (offsets, lengths, aliases, indices), the value chains (a change
   after the time table, a value longer than its chain), the frame, the hierarchy entries
   (unknown types, handle numbers, port lengths), FastLZ (level, offsets, lengths) and the
   LEB128 numbers (more than 32 or 64 bits).
3. **No allocation by a count of the file.**
   - `read_bytes` grows with the bytes that arrive (at most 64 KiB first) and checks the length.
   - A zlib or gzip block is decompressed with a limit and the result must be exactly the stated
     length; the output follows the data, not the claim.
   - An LZ4 block states its output length, which the decoder allocates: it is refused when it
     is more than 255 times the block plus 64 bytes (the most LZ4 can expand).
   - FastLZ decodes into a vector that grows with its output and stops at the stated length.
   - The geometry's signal count, a time table's step count and the blackout count must fit the
     bytes that carry them (a signal, a step and a blackout take at least one, one and two
     bytes); the number of signals is at most 2^32 - 2.
   - The data blocks must state the number of signals of the geometry; the chain tables are
     sized by that number, the offsets and aliases are checked against it.
   - Every vector that follows a count uses `try_reserve`.
4. **Memory of a pass.** Upstream sizes `head_pointer`, `length_remaining` and `scatter_pointer`
   by all signals per section. Here the chains of a pass are one entry per selected signal that
   has data in the section; the time table of a section is read per section, and the whole time
   table is never read (`open_and_read_time_table` is gone). The table of the data of the
   signals of a section is 12 bytes per signal of the file, as upstream.
5. **Blocks.** Every block must end inside the file, so a cut file is an error at `FstMeta::read`
   and not an I/O error later; the header must be 329 bytes; a second header, geometry or
   hierarchy block is an error. A file in a gzip wrapper is `Unsupported` (upstream unpacks it
   into memory with the size from the file). A file without geometry or hierarchy is an error
   that names the side file `.fst.hier`, which is not read.
6. **Hierarchy.** The entries are `Scope`, `UpScope`, `Var` and `Attribute`; the attributes are
   consumed and not decoded (the environment variable, value list and unknown ones, which
   upstream stops on with `todo!`, are consumed like the others). A variable has its kind
   (bits, real, text, event) and the index of its signal (from 0); an alias must point to a
   signal that came before, and a signal must exist in the geometry.
7. **Times.** `FstHeader::end_time` is the later of the end time of the header and of the last
   data section, as a writer that did not finish leaves the header at 0. The blackouts are
   exposed (`FstMeta::blackouts`).
8. **Unchanged.** The decoding of the packing types, the value change chains and the frame.

## Why a copy and not a fork

The repair is specific to the read rules of this repository, and the delta is a rewrite of the
read path that upstream would not take as it is. Replace the copy with an upstream release when
that release has no panic or allocation by a file number on the read path, passes the tests of
`crates/sc-wave/tests/it/fst_malformed.rs` and `fuzz.rs`, and has the blackouts and the
per-signal chains.

The root workspace excludes this directory and `sc-wave` depends on it by path.
