---
title: craft-worker
description: Pinned external binaries that run one job per process.
---

Layer 2. It may use `craft-kernel`, its same-layer exception.

`craft-worker` owns worker processes: pinned external binaries that run one job per process. It holds:

- the pins and the manifest,
- the request and response exchange with budgets,
- the runner,
- the knobs,
- the codes (prefix `WRK`).

It depends on `craft-api`, `craft-kernel`, `blake3`, `rustix`, `serde` and `serde_json`. The `sc-test-worker` binary serves the tests.

Design page: [worker processes](/design/platform/worker-processes/).
