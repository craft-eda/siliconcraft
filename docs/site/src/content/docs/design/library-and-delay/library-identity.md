---
title: Library identity and caching
---

## Decision

A compiled library has two hashes. They have different jobs.

- The **input hash** is the build cache key. It is the blake3 of the format version, the input files with their roles, the lib-build knobs and the tool build id. The cell LEF files are sorted by their own digest first, so the order they are given in does not matter. Paths are not hashed. A build is reused only when the input hash matches.
- The **body digest** is the identity of the library. It is the blake3 of the body bytes, stored in the file header as `body_blake3` and returned by `Library::digest`. Designs and checkpoint hashes name a library by this digest and never by the input hash.

The tool build id is part of the input hash and is not part of the body digest. The format version is 1 and the format is not yet stable, so there is no manual algorithm version: any change to the tool gives a new input hash and a rebuild.

## Wire RC of the layers

A technology LEF may have no `RESISTANCE` and `CAPACITANCE` on its routing layers: the ASAP7 LEF has none, and the timer then stops with `TIM0403`. The LEF stays as published (readers are fixed, inputs are not). The RC is a parameter of `lib.build` instead: `layer_rc` (per routing layer, `resistance_kohm_per_um` and `capacitance_ff_per_um`) and `via_rc` (per cut layer, `resistance_kohm`). The values are stored in the layers of the library, and the input hash covers them (sorted by layer name, floats by bits; an empty parameter leaves the hash as it was). A library is one corner, so one corner has one set; several corners are several builds.

- A layer with RC in the LEF and in the parameter takes the parameter, and the note `LB0076` gives both values. The LEF is not changed.
- A layer with neither stays without RC, and the timer names it (`TIM0403`) when it needs it.
- A parameter layer that is not a routing layer (a cut layer for `via_rc`) of the LEF is `LB0075`; a value that is not a finite number of at least 0 is `LB0077`; a layer given twice is `LB0078`.
- The estimate is a choice of the timing flow and not technology data: `wire.layers` takes the mean RC of the lowest N routing layers for signal nets, and `wire.clock_layers` the same for the nets of the clock network that have a wire model (-1 takes `wire.layers`). A net is a clock net when its driver is a member of the clock network (`ClockNet::is_member`); a member that carries no data is ideal and has no wire, so the nets that `wire.clock_layers` changes today are the members behind a generated clock on a register output.
- ASAP7 values. The bench kit entry (`[kit.asap7]` of `bench/reference/synth.toml`) passes the nine `set_layer_rc` rows and the nine via rows of `flow/platforms/asap7/setRC.tcl` [@orfs-asap7-setrc], with the line rule in the comment of the kit entry, so the OpenROAD reference flow reads the same file and both sides have the same layer values. The file's `set_wire_rc -signal` and `-clock` lines carry one value each and name no layer, and no count of the lowest layers reproduces them. The kit takes `wire.layers` 9, the count whose means by direction have the least mean relative error to the signal line (3 to 36 percent per number). The same count is the best for the clock line too; the kit takes 7 for `wire.clock_layers` (7 to 55 percent per number) so that the two knobs differ, which is a choice and not a fit. The layer `Pad` has no row, so `wire.layers` 0 (all layers) stops with `TIM0403` on ASAP7.

## Evidence

- Correctness of caching. The fit and the readers are code, so a change to them can change the output without any change to the input files. A key made from the input files alone could return a stale library. Putting the tool build id in the key makes a stale hit impossible while the algorithms change often.
- No cascade of checkpoint hashes. A checkpoint hash covers the hash of its input. If that input were named by the input hash, every new tool build would change the hash of every downstream checkpoint, even when the library bytes did not change. With the body digest as the identity, a rebuild that gives the same bytes gives the same digest, and nothing downstream is invalidated. This holds for new tool builds. Any change to an input file, even whitespace, changes the input digests stored in the body and so the identity.
- Wire RC: tests assert the notes and errors with their messages (`techrc_tests.rs`), that the parameter changes the input hash and the body digest (`tests/it/asap7.rs`), that Steiner timing on the ASAP7 build runs with the parameter, stops with `TIM0403` without it, gives the mean of the values given, and that `wire.clock_layers` changes the RC trees of the clock nets only (`tests/it/layer_rc.rs` of `sc-timing`).
- Tests on the sky130 library: two builds with different tool versions have different input hashes, the same body digest and the same library; permuting the cell LEF files gives the same input hash and the same digest; changing one cell LEF changes the input hash.

## Revisit when

The format is declared stable. An explicit algorithm version could then replace the tool build id in the cache key, so that a change that does not touch the output also keeps the cache.
