---
title: SDC
description: The SDC reader.
---

## Read and written

`io.read_sdc` reads SDC files into the constraint model. Nothing writes SDC. SDC is Tcl syntax, but the reader has no Tcl interpreter: it reads a fixed subset (literal and quoted words, `set`, variable and bracket substitution, one object query, `list` and numeric `expr` in a bracket). Anything else is an error with a span. See [SDC reader](/design/formats-and-io/sdc-reader/) and [constraint model](/design/timing/constraint-model/).

## Round trip

None: there is no writer.

## Coverage

The reference is the SDC 2.2 application note [@sdc22]. Every command of its tables and every argument of its syntax appendix has a row. A command that is not supported follows one rule, by what skipping it does to timing: a folded note when it changes no result (`SDC0003`), a folded warning that names its issue when it can leave timing optimistic (`SDC0015`), and an error otherwise.

See the [SDC coverage](/coverage/sdc/) and the codes with prefix `SDC` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/sdc/`.
