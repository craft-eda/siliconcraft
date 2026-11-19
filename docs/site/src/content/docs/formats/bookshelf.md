---
title: Bookshelf
description: The Bookshelf reader and writer.
---

## Read and written

- `io.read_bookshelf` reads `.nodes`, `.nets`, `.pl`, `.scl` and an optional `.wts`. The `.aux` file is not read. A Bookshelf design has no cell library, so the command groups the nodes into masters and builds a synthetic library, one Bookshelf unit being one micron.
- `io.write_bookshelf` writes `.aux`, `.nodes`, `.nets`, `.pl` and `.scl`, all in one directory. It writes no `.wts`.

See [Bookshelf masters](/design/formats-and-io/bookshelf-masters/).

## Round trip

For a design loaded from Bookshelf and without unplaced instances, reading the written files gives an equal design. For any other design, masters and pins are renamed (`m<k>`, `p<i>`), so it is not equal. Writing a design twice gives the same files.

## Coverage

The versions are Limbo and DAC2012. Every construct is supported, ignored with a note, or an error; ignored and unknown constructs give one folded diagnostic with a count (`BKS0003`, `BKS0004`).

See the [Bookshelf coverage](/coverage/bookshelf/), which also lists what the writer emits, and the codes with prefix `BKS` in the [code reference](/reference/codes/). Code: `crates/sc-bookshelf/src/` (the reader) and `crates/sc-io/src/bookshelf/` (the loader and the writer).
