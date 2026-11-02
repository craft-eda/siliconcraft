---
title: sc-equiv-cert
description: The certificate stage of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses no other crate of the group.

`sc-equiv-cert` holds the judge of the pinned certificate checker (`certifaiger::judge`), a pure function of the exit status and the output streams. It reads no AIGER file and no trace. It raises no codes.

It depends on no workspace crate, dev-dependencies included. `cargo xtask layers` computes its closure.

Design page: [Equivalence](/design/equivalence-check/).
