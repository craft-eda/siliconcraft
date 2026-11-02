---
title: sc-frontend
description: The RTL frontend.
---

Layer 2. It may use `sc-kernel`, `sc-slang` and `sc-worker`, its same-layer exceptions.

`sc-frontend` owns the RTL frontend:

- the `rtl` checkpoint extension, which holds the RTL source texts,
- the slang exchange that the worker writes, and the run of the worker on the request of [sc-slang](/crates/sc-slang/),
- the construct table,
- the lowering to the Word IR.

It depends on `sc-api`, `sc-core`, `sc-db`, `sc-slang`, `sc-word` and `sc-worker`. Codes use the prefix `RTL`.

The commands that use it, `rtl.read` and `synth.elaborate`, are in [sc-app](/crates/sc-app/).

Design pages: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/) and [RTL lowering](/design/frontend-and-synthesis/rtl-lowering/). Format: [slang exchange](/reference/slang-exchange/).
