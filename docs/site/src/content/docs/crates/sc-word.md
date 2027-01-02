---
title: sc-word
description: The Word IR, the word-level circuit of synthesis.
---

Layer 1. It may use `sc-db` and `sc-irtext`, its same-layer exceptions.

`sc-word` owns the Word IR, the word-level circuit of synthesis:

- the model,
- the checkpoint extension (values `WORD` and `WORD_GOLDEN`),
- the verifier,
- the text form (on the `sc-irtext` toolkit),
- the copy of modules from one value into another (`WordIr::import`) and the link of values whose modules call each other (`link`),
- the knobs.

It depends on `sc-api`, `sc-core`, `sc-db`, `sc-irtext` and `serde_json`. Codes use the prefix `WRD`.

Design pages: [Word IR](/design/frontend-and-synthesis/word-ir/) and [extension sections](/design/platform/extension-sections/).
