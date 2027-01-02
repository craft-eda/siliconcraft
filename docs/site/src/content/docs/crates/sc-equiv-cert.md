---
title: sc-equiv-cert
description: The certificate stage of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses no other crate of the group.

`sc-equiv-cert` holds:

- `cones`, the checker that decides: it makes the claims of one step itself and repeats each step of the proof ([The certificate](/design/equivalence-check/cones/#the-certificate)),
- `solver`, CaDiCaL as a process, with its proofs checked by [sc-lrat](/crates/sc-lrat/),
- `aiger`, the reader of the AIGER files,
- `check`, the split checker of witness circuits, and `certifaiger`, the judge of the output of the pinned certifaiger: the two oracles that the tests compare.

It raises no codes: `sc-equiv` maps its results.

It depends on no workspace crate but `sc-lrat`, dev-dependencies included. `cargo xtask layers` computes its closure.

Design page: [Certificates and traces](/design/equivalence-check/certificates/).
