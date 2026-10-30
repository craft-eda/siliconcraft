---
title: sc-slang
description: The request of the slang worker.
---

Layer 2. It may use `sc-worker`, its same-layer exception.

`sc-slang` owns what is sent to the slang worker:

- the options that change what slang reads (`SlangOptions`, `Compat`, `CompilationUnit`),
- the knobs that set the options and their mapping to `SlangOptions`,
- the fixed elaboration limits (`SlangLimits`, `SLANG_LIMITS`),
- the canonical bytes of the request bundle,
- the worker job that carries it.

It reads no exchange and knows no design database. [sc-frontend](/crates/sc-frontend/) re-exports it and reads the answer; the equivalence checker builds its own requests from it. It depends on `sc-api` and `sc-worker` and has no codes.

Design pages: [slang settings](/design/equivalence-check/slang-settings/) and [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/).
