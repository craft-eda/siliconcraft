---
title: craft-mmap
description: Read-only memory-mapped file access.
---

Layer 1.

`craft-mmap` owns read-only memory-mapped file access. Its only `unsafe` block is the `Mmap::map` call; the other crate with `unsafe` is [`sc-gpu`](/crates/sc-gpu/), for the device calls.

It depends on `memmap2` and `tempfile` only and uses no workspace crate. [craft-db](/crates/craft-db/) uses it for checkpoint reads and writes.
