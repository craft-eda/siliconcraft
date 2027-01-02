# Pinned fst-reader source

This directory is fst-reader 0.17.1 from the crates.io release archive:
<https://crates.io/api/v1/crates/fst-reader/0.17.1/download>.

- Archive SHA256: `a9875223756618df05c8e7aae5e6a704fab17940337eb5b2fb962ed03853b4ce`.
- Upstream commit: `209e9243a8de2cbfac735727d2f5eca667239ead`, as recorded in `.cargo_vcs_info.json`.
- Upstream source: <https://github.com/ekiwi/fst-reader/tree/209e9243a8de2cbfac735727d2f5eca667239ead>.
- License: BSD-3-Clause. The copyright lines of the source files (the Regents of the University of California, and Cornell University) and `LICENSE` are retained; every file of `src/` carries them, `error.rs` included.
- The archive hash identifies the original archive, not this tree. This tree is a rewrite of the
  read path of the archive; the format decoding (block layout, varints, the value change chains,
  the packing types, the hierarchy entries) follows the upstream source.

## Why

`craft-wave` reads files of any origin, and a reader must never panic on file content, never
allocate by a count read from the file and never print. The upstream read path has `assert!`,
`todo!`, `unwrap`, unchecked indexing and arithmetic on file content, and allocations sized by
numbers in the file (`Vec::with_capacity(max_handle)`, `vec![0; uncompressed_length]`). A failed
allocation aborts the process, so a guard around the call cannot catch it.

## Local delta

Every item is a change to the read path. No format is added.

1. **API.** The file is described once by `FstMeta` (header, geometry, blackouts and data
   sections, no values and no time table) and the passes take it by reference with their own
   input, so many readers of one file run in parallel. The read of the values is in
   `section.rs` (item 12); the single pass `read_signals` and its `FstFilter` are gone, as nothing
   called them. The writer, all `#[cfg(test)]` code, `tests/`, `examples/` and the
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
   - An LZ4 block states its output length. It is refused when it is more than 255 times the
     block plus 64 bytes (the most LZ4 can expand) and when it is more than 1 GiB (the ratio
     alone lets a block of 255 MB state 65 GB, and a Duo block states its second level from
     the first). The output is reserved with `try_reserve_exact` (`ReaderError::NoMemory` when
     it fails) and decoded with `decompress_into`, so no allocation by a stated length can abort.
   - FastLZ decodes into a vector that grows with its output and stops at the stated length.
   - The geometry's signal count, a time table's step count and the blackout count must fit the
     bytes that carry them (a signal, a step and a blackout take at least one, one and two
     bytes); the number of signals is at most 2^32 - 2.
   - The data blocks must state the number of signals of the geometry; the chain tables are
     sized by that number, the offsets and aliases are checked against it.
   - Every vector that follows a count uses `try_reserve`; a failure is `ReaderError::NoMemory`,
     which is not a fault of the file and has its own error (upstream has none).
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
   exposed (`FstMeta::blackouts`). The data sections must be in time order (a section may not
   start before the one before it ends, nor end before it starts) and the times of the table of a
   section must be inside its start and end time, so the callbacks never see time go back;
   upstream does not check. `FstHeader::time_zero` is exposed; the reader does not add it to the
   times.
8. **Chains.** A value is read from its own chain only (the slice has the length that the chain
   table gives), and the sum of the lengths of a value is checked. Upstream reads from the rest
   of the buffer of all chains and adds unchecked.
9. **Ports.** A variable of type 18 (port of extended VCD) has the kind `FstVarKind::Port` and
   the length written in the hierarchy; upstream turns that length into `(length - 2) / 3`
   and reads its values as bits. The reader of `craft-wave` refuses a port.
10. **Other differences in decoding, none for a valid file we know of.**
    - a zlib chain reads `len - skiplen` bytes, upstream `len`;
    - a real is always 8 raw bytes, upstream reads one byte as a two state value when bit 0 of
      the length number is clear (the copy follows the C reader);
    - scope types 252 to 255 are refused, upstream accepts them;
    - a read has no start time, only an end time (the `end` of `Chains::walk`); upstream has both.
11. **Unchanged.** The decoding of the packing types (zlib, FastLZ, LZ4), the dynamic alias
    tables, the value change chains and the frame, for a valid file.

12. **Parallel read.** A pass over the file is built from parts that a caller can run in parallel
    (`section.rs`); the single pass `read_signals` of upstream is not kept.
    - `FstMeta::read_section` reads the index of one data section (`SectionIndex`: its time
      table, the table of its chains and, for the first section when it has no change at its start
      time, the frame as a table of offsets), so sections are read independently, each with its
      own input. `FstMeta::section_count` and `section_span` describe the sections.
    - `SectionIndex::load_chains` reads and unpacks the chains of a list of signals into
      `Chains`. Chains that lie within 64 KiB of each other (at most 4 MiB in one read) are read
      with one read in the order of the file, where upstream seeks and reads five times per
      chain (`group_reads` makes the groups from the offsets and lengths, with the limits as
      arguments so that a test can use small ones); an LZ4 chain is decoded into the one buffer
      of the set (`lz4_append`), not into a vector of its own. A chain holds at most 1 GiB
      unpacked for every packing (item 3 gives the same limit for an LZ4 block); a
      zlib or FastLZ chain is decoded into a vector of its own first, so for a moment it takes
      twice its size. The list is in the order of the signals asked for, so the order of the
      callbacks at one time is that of the walk (mask order).
    - `Chains::clear` drops the chains and the table of the walk, so `walk_steps` without
      `start` is an error (`Corrupt`) and not a read of a stale table. `walk_chain` reads a chain
      from its first byte, also after `start` or `walk_steps`.
    - `Chains::walk`, `start` and `walk_steps` give the changes in the order of time, all at
      once or a number of time steps at a time (the state of the walk is in `Chains`), with the
      slot of the signal (its place in the list) next to its index. `Chains::walk_chain` gives
      the changes of one chain alone, in its own order of time, without the time table scan.
    - `SectionIndex::frame_value` gives the value of one signal in the frame, from a table of
      offsets made when the frame is read.
    - A chain is read from its own bytes only, also for the time delta that follows a value
      (upstream and the first version of the copy read it from the rest of the buffer). A chain
      whose length number does not fit its bytes is an error (`Corrupt`), also when its first
      byte is the start of a longer number.

## Why a copy and not a fork

The repair is specific to the read rules of this repository, and the delta is a rewrite of the
read path that upstream would not take as it is. Replace the copy with an upstream release when
that release has no panic or allocation by a file number on the read path, passes the tests of
`crates/craft-wave/tests/it/fst_malformed.rs` and `fuzz.rs`, and has the blackouts and the
per-signal chains.

The root workspace excludes this directory and `craft-wave` depends on it by path.
