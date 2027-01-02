---
title: craft-alloc-probe
description: A counting allocator for tests.
---

Layer 0. It is a test-only crate and a dev-dependency only.

`craft-alloc-probe` owns `Counting`, a global allocator that forwards to the system allocator and records the largest single allocation. A reader test uses it to assert that a hostile header does not allocate by its counts.

The `unsafe` code of the allocator is confined here. Other crates forbid `unsafe` and use `Counting` through its safe API.
