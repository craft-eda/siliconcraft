---
title: craft-irtext
description: The shared toolkit of the IR text forms.
---

Layer 1. It may use `craft-db`, its same-layer exception.

`craft-irtext` holds what the text forms of the Word IR and the Bit IR share:

- spans and the error of a text reader,
- the lexer and the layout check of the canonical form,
- the token cursor, with the syntax of headers, regions and attributes,
- the printing helpers for strings, constants, values and regions,
- the region plan of a parse,
- with the `testing` feature, a round-trip and mutation harness for tests.

It depends on `craft-api`, `craft-core` and `craft-db`. It has no codes of its own: each IR passes the codes that its reader raises.

Design pages: [Word IR](/design/frontend-and-synthesis/word-ir/) and [Bit IR](/design/frontend-and-synthesis/bit-ir/).
