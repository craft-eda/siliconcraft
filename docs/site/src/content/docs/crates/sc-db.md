---
title: sc-db
description: The design database, checkpoints, compiled libraries and constraints.
---

Layer 1. It may use `sc-mmap`, its same-layer exception.

`sc-db` owns the design database:

- chunked copy-on-write columns and tables,
- transactions (`Txn`), snapshots and the undo journal,
- compaction,
- the checkpoint format,
- the compiled library model and the `.sclib` format,
- the constraint model.

It also owns `Csr`, the single CSR table type, which `sc-kernel` re-exports.

Codes use the prefixes `DB` and `SCL`.

Design pages: [names and buses](/design/names-and-buses/), [instance pin lists](/design/instance-pin-lists/), [route segments](/design/route-segments/), [library sets](/design/library-sets/), [constraint model](/design/constraint-model/). Formats: [checkpoint](/reference/checkpoint-format/) and [sclib](/reference/sclib/).
