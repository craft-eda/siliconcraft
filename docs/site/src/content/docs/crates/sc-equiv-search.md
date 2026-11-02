---
title: sc-equiv-search
description: The untrusted search of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-aig`.

`sc-equiv-search` holds the module stubs for the SAT interface, random simulation, candidate pairs from the name tables, induction, the witness circuit, bounded model checking and the x-rail checks. Nothing it computes is trusted: the certificate decides. It raises no codes.

It depends on `sc-equiv-aig`.

Design page: [Equivalence](/design/equivalence-check/).
