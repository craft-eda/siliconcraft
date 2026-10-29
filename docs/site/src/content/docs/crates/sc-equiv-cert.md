---
title: sc-equiv-cert
description: The certificate stage of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses no other crate of the group.

`sc-equiv-cert` holds the module stubs for the driver of the pinned certificate checker, the own minimal AIGER reader and the checked trace. It raises no codes.

It depends on no workspace crate, dev-dependencies included. `cargo xtask layers` computes its closure.

Design page: [Equivalence](/design/equivalence-check/).
