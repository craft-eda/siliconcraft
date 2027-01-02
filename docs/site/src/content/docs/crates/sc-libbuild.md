---
title: sc-libbuild
description: The lib build, from Liberty and LEF to a compiled library.
---

Layer 2. It may use `sc-io`, its same-layer exception.

`sc-libbuild` owns the lib build: it turns Liberty and LEF files, or a synthetic source, into a compiled library. It covers merge, units, electrical data, cell families, functions, physical data, the delay fit and the `.sclib` encoding through [craft-db](/crates/craft-db/).

The synthetic source builds the library of a Bookshelf design from its masters: one routing layer, one core site and a unit delay, with one Bookshelf unit as one micron.

Codes use the prefix `LB`.

Design pages: [library identity](/design/library-and-delay/library-identity/), [delay model](/design/library-and-delay/delay-model/), [Bookshelf masters](/design/formats-and-io/bookshelf-masters/). Format: [sclib](/reference/sclib/).
