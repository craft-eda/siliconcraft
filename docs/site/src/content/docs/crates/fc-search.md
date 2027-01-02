---
title: fc-search
description: The untrusted search of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses `craft-model-aig`.

`fc-search` holds what finds an answer and is not trusted:

- the pairs of gold and implementation registers by name (`names`, `regpair`),
- the reader of the record of synthesis (`record`),
- the random simulation of an AIG from reset, on the kernel `craft-sim` (`simulate`),
- the bounded search for traces (`bmc`) and the encoding of an AIG for the solver (`sat`),
- `Candidate`, a guessed relation between two register bits.

The certificate and the replay of a trace decide. It raises no codes.

It depends on `craft-model-aig`, `craft-sat`, `craft-kernel` and `craft-sim`.

Design page: [Names, record and simulation](/design/equivalence-check/search/).
