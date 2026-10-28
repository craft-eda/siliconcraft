---
title: sc-worker
description: Pinned external binaries that run one job per process.
---

Layer 2. It may use `sc-kernel`, its same-layer exception.

`sc-worker` owns worker processes: pinned external binaries that run one job per process. It holds:

- the pins and the manifest,
- the request and response exchange with budgets,
- the runner,
- the knobs,
- the codes (prefix `WRK`).

It depends on `sc-api`, `sc-kernel`, `blake3`, `rustix`, `serde` and `serde_json`. The `sc-test-worker` binary serves the tests.

Design page: [worker processes](/design/platform/worker-processes/).
