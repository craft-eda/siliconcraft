---
title: sc-mmap
description: Read-only memory-mapped file access.
---

Layer 1.

`sc-mmap` owns read-only memory-mapped file access. It holds the only `unsafe` block in the workspace, the `Mmap::map` call.

It depends on `memmap2` and `tempfile` only and uses no workspace crate. [sc-db](/crates/sc-db/) uses it for checkpoint reads and writes.
