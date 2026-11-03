---
title: Liberty
description: The Liberty reader.
---

## Read and written

`lib.build` reads one Liberty file, or several of one corner with the same units (`extra_liberty`, see [library sets](/design/library-and-delay/library-sets/)), together with the LEF files, and compiles them into a library (`.sclib`). Nothing writes Liberty. See [sc-libbuild](/crates/sc-libbuild/) and the [`.sclib` format](/reference/sclib/).

## Round trip

None: there is no writer. The compiled library is identified by its body digest, which does not depend on the input paths or the tool build. See [library identity](/design/library-and-delay/library-identity/).

## Coverage

The inventory is the Liberty Reference Manual [@liberty-rm] and User Guide Volume 1 [@liberty-ug1] (suite R-2020.09) and the three CCS characterization guides. Every construct is supported, ignored with a note, or an error. Ignored and unknown constructs give one folded diagnostic per construct with a count (`LIB0005`, `LIB0006`). A physical library file is rejected with `LIB0010`. A library without `delay_model` takes the published default `table_lookup` with a note (`LIB0011`).

See the [Liberty coverage](/coverage/liberty/) and the codes with prefix `LIB` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/liberty/`.
