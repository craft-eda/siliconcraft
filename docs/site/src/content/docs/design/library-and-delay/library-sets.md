---
title: Library sets
---

## Decision

A design holds at most one library set, `Design::libs: Option<Arc<LibSet>>`. A `LibSet` has one corner name and a list of compiled libraries (`.sclib` files), each with the path it was read from, its body digest and the decoded `Library`. `Txn::set_libs` loads it (`DB0205` when one is loaded already) and logs `Op::SetLibs`, so undo unloads it. A set has one corner.

A kit that ships the cells of one corner in several Liberty files (ASAP7: INVBUF, SIMPLE, AO, OA and SEQ) is built into one library: `lib.build` takes the further files as `extra_liberty`. Each file is read on its own and its cells are applied to the masters with its own units and thresholds; a file may have other units, which convert its numbers to ps, fF and nW, and other library thresholds, which its cells keep on their pins (see the delay model page), a cell in two files is `LB0005`, the wire-load models of all files are in the library (`LB0167` for one name with other values in two files, `LB0168` when a later file gives another default), and the library name is the `library` names joined by `+`. The input hash covers the Liberty files in the order given. A cell LEF file may define the site its macros use (`LB0073` for a name defined twice).

`LibCellId` numbering: the masters of `libs[0]`, then those of `libs[1]`, and so on, each library in its own name order. `LibSet::cell` finds a cell by name, `lib_of` maps an ID back to the library and the index inside it.

Layers and sites come from `libs[0]`. Every other library must have equal layer and site lists and the same DBU per micron, so a `LayerId` and a `SiteId` mean the same in every library (`DB0203`, `DB0202`). A cell name may be defined in one library only (`DB0201`). `Master::family` and `Master::footprint` are indices into the master's own library, not into the set: call `lib_of` first.

With a library set loaded, `Txn` checks layers (tracks, I/O pin shapes, routing blockages, route segments) against `layers().len()` and gives `DB0010`; `add_inst` with a library cell checks the ID against `cell_count` (`DB0002`). `set_libs` refuses a set that lacks a layer or cell a live row already uses. Without a library set every layer is accepted and no library cell exists.

Two sets are equal when they have the same corner and the same digests in the same order. Paths do not count, so `Design::content_eq` ignores where the files are.

A checkpoint has three sections: `libset.corner` (0 or 1 rows), `libset.path` (one name ID per library) and `libset.digest` (32 bytes per library). Each path is stored as it was given and is never made absolute. The reader opens the files again and compares the digests. A file that is missing, cannot be read or has another digest gives `DB0107`, with the path and both digests as `blake3:<hex>`. The reader also rejects a live row whose cell or layer is outside the loaded set (`DB0106`).

A resume from another working directory with relative library paths therefore gives `DB0107`.

## Evidence

- Libraries are megabytes: the `.sclib` that `lib_load_sky130` builds from the sky130_fd_sc_hd tt_025C_1v80 Liberty file (12,841,637 bytes), the nom technology LEF (18,167 bytes) and the 437 cell LEFs is 3,535,601 bytes. A run writes one checkpoint per step, except that a query step writes a small alias file that names the checkpoint holding its design. Storing the library in each checkpoint would copy it every step. The body digest is the identity of a library (page "Library identity"), so a path and a digest are enough to find the same library again and to know when it is not the same.
- The step hash already covers the `.sclib` body digest of the input of `lib.load`, so a changed library changes the hash of every later step. The digest check at load time catches a file that was changed after the checkpoint was written, which the hash cannot.
- One library per ASAP7 Liberty file does not load as a set: the one cell LEF of the kit has every macro, so each library holds all 212 macros (the cells of the other groups as LEF-only masters) and the second one is `DB0201`. Built together, the five files give 202 cells with Liberty data and 10 LEF-only masters (tap and filler cells), with no error (`sc-libbuild` `tests/it/asap7.rs`, which needs `SC_ASAP7`).
- Equal layer and site lists make `LayerId` and `SiteId` plain indices. Without that rule, every use of a layer would need the library it belongs to.

## Revisit when

- Checkpoints must move between machines without their libraries: store the library in the run directory by digest instead of by path.
- Multi-corner sets land (#79): the set then needs one library list per corner.
