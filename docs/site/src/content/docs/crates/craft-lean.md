---
title: craft-lean
description: The export of the Word IR to Lean 4.
---

Layer 3. It uses `craft-word` and `craft-kernel`.

`craft-lean` exports a Word IR to one Lean 4 file, a shallow embedding that a proof of a design against a Lean specification starts from:

- `export(ir, top)` and `export_text(text, file, top)` give the file, deterministic and with the modules written in parallel, in hierarchy order;
- each module is a namespace with the structures `Inputs`, `State`, `Free` and `Outputs` and the functions `outputs`, `next` and `step`;
- the single clock check refuses a design whose registers and write ports do not all step on one clock;
- the Lake package `ScWord` (`lean/` in the crate) holds one definition per op, the trusted meaning of the Word IR, and the simp set `sc_ops`.

The non-test code does not use the evaluators of `craft-word`; the tests in `tests/it/` hold the Lean semantics equal to the reference evaluator by a differential test that runs `lean`. `io.write_lean` and `io.write_word` are registered by `sc-cmd-io`. The diagnostic codes use the prefix `WLN`.

Design page: [Lean export](/design/frontend-and-synthesis/lean-export/).
