---
title: craft-db
description: The design database, checkpoints, compiled libraries and constraints.
---

Layer 1. It may use `craft-mmap` and `craft-rcx-rules`, its same-layer exceptions.

`craft-db` owns the design database:

- chunked copy-on-write columns and tables,
- transactions (`Txn`), snapshots and the undo journal,
- compaction,
- the checkpoint format,
- the compiled library model and the `.sclib` format,
- the constraint model.

It also owns `Csr`, the single CSR table type, which `craft-kernel` re-exports.

Codes use the prefixes `DB` and `SCL`.

Design pages: [names and buses](/design/platform/names-and-buses/), [instance pin lists](/design/platform/instance-pin-lists/), [route segments](/design/platform/route-segments/), [library sets](/design/library-and-delay/library-sets/), [constraint model](/design/timing/constraint-model/). Formats: [checkpoint](/reference/checkpoint-format/) and [sclib](/reference/sclib/).
