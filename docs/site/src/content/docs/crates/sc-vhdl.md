---
title: sc-vhdl
description: The VHDL library downto, linked in-process.
---

Layer 2. It has no same-layer exception.

`sc-vhdl` links the VHDL library `downto`. `elaborate` runs its `design` stage on VHDL-2008 sources for one top entity and returns:

- the library, entity and architecture of the top unit, its ports with their modes, and the warnings and notes (`Top`), or
- the reason that there is no top unit (`Failure`): a request that does not fit the sources, or the diagnostics of the sources.

No command uses it. VHDL designs are read through [sc-ghdl](/crates/sc-ghdl/) and [sc-frontend](/crates/sc-frontend/). It depends on no other crate of the workspace and has no codes.

Design page: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/).
