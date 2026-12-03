---
title: sc-ghdl
description: The request of the GHDL worker.
---

Layer 2. It may use `sc-worker`, its same-layer exception.

`sc-ghdl` owns what is sent to the GHDL worker:

- the options that change what GHDL reads (`GhdlOptions`, `VhdlStd`),
- the knobs that set the options and their mapping to `GhdlOptions` (`GhdlKnobs`),
- the fixed elaboration limits (`GhdlLimits`, `GHDL_LIMITS`),
- the canonical bytes of the `sc-ghdl-request` v1 bundle (`bundle`, `request`),
- the worker job that carries it (`worker_request`).

It reads no exchange and knows no design database. [sc-frontend](/crates/sc-frontend/) re-exports it and reads the answer. It depends on `sc-api` and `sc-worker` and has no codes.

Design page: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/).
