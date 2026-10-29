---
title: Technology mapping
description: The usable library cells, grouped by NPN class, and the rules that keep cells out of synthesis.
---

## Decision

Mapping reads the library once into a `MatchLib` and never looks at the library files again. A cell enters it only when it is usable, and combinational cells are grouped by NPN class so that a function is looked up, not searched.

- **Usable.** A cell is usable when its Liberty `dont_use` flag is off and no pattern of the knob `synth.dont_use` matches its name. Both rules apply everywhere a cell is chosen: the combinational classes, the inverter, flops, latches, clock gates, three-state cells and tie cells, and `synth.insert_ties`. A cell without a Liberty area cannot be priced and is left out, also as a tie cell: one rule (`tie_cell` and `best_tie`) serves `synth.insert_ties` and `MatchLib`.
- **The knob `synth.dont_use`.** A list of name patterns, empty by default. `*` stands for any run of characters (also none), `?` for exactly one character and `\` makes the next character plain. A pattern matches the whole cell name. On the command line, quote the list for the shell: `--set 'synth.dont_use=["a*","b?"]'`. An empty pattern or one that ends in a lone `\` is `SYN0303`. The patterns come from `sc_io::glob`, the matcher the DEF loader and the timer already use, so no new crate is added.
- **Why a list type.** The knob is an ordered list of strings, so it has its own knob type (`list`, a TOML array of strings) instead of the table form of `tie.cell`. A table needs a value for every key, and here the value would carry no meaning. A table also sorts its keys, so the order a user wrote would be lost and two spellings of one list would be two step hashes. The list keeps the order as written and has a plain `--set synth.dont_use=["a*","b?"]` form.
- **Candidates.** A combinational cell is a candidate when it has exactly one output pin, no three-state output, no `inout` signal pin, and a truth table of 1 to 6 inputs on that pin. Cells with several outputs (adders), sequential cells, three-state cells and tie cells are indexed on their own and never matched by function.
- **NPN classes.** Two functions are NPN-equivalent when negating inputs, permuting inputs and negating the output turn one into the other [@burch-iccad92]. The canonical form of a function is the smallest 64-bit table in its class, found by trying every transform: the permutations in adjacent-swap order, the input negations in Gray-code order and both output phases, each step a few word operations. The first transform that reaches the smallest table is kept, so the result depends only on the function.
- **Matches.** `MatchLib::matches(tt, k)` returns the cells of the class of `tt`, sorted by area and then by `LibCellId`, each with the leaf that feeds every cell input, the input negations and the output negation. A cell of the class is a match whatever its drive strength or pin order.
- **The inverter.** The smallest usable cell with one input and the negated input as output. A library without one is `SYN0304`.
- **The area estimate.** `MatchLib::estimate` gives the smallest area of a usable 2-input AND in any phase (AND, NAND, OR, NOR, with inputs negated or not) and of a usable 2-input XOR or XNOR. The logic optimisation prices a node by them. A class with no usable cell has no price (`None`), and the library is still accepted: a library without XOR cells is a legal library.
- **A function nothing covers.** `MatchLib::require(tt, k)` fails with `SYN0301` when no usable cell implements the function in any input order or phase. The mapper asks for the functions it must cover; the library as a whole is never refused for lacking one.
- **An explicit choice wins over the Liberty flag.** A cell that the RTL instantiates by name stays as written, also when the library flags it `dont_use` or a pattern matches it (the note `SYN0302`; no pass raises it yet). A cell named in `tie.cell` is used as named when only the Liberty flag excludes it, with the note `APP0905`. The flag still keeps the cell out of every choice by function. A cell that is both named in `tie.cell` and matched by a pattern of `synth.dont_use` is the error `APP0906`: both are the user's own choices and they contradict each other.

```mermaid
flowchart TD
  lib["Library set"] --> use{"Usable?"}
  flag["Liberty dont_use flag"] --> use
  knob["synth.dont_use patterns"] --> use
  use -->|"no"| out["Left out"]
  use -->|"yes"| kind{"Kind of cell"}
  kind --> comb["One output, 1 to 6 inputs: NPN class"]
  kind --> seq["Flop, latch, clock gate"]
  kind --> tri["Three-state output"]
  kind --> tie["No signal input, constant output"]
  comb --> inv["Smallest inverter"]
  comb --> est["Area of AND2 and XOR2"]
```

## Evidence

- The definition of NPN equivalence, with input negation, input permutation and output negation, is from Burch and Long [@burch-iccad92]. The 16 functions of two inputs fall into four classes: the constants (2 functions), the single-input functions and their negations (4), the AND-like functions with one or three rows set (8) and the XOR-like functions (2). A test lists the classes from `canonical`.
- The canonical form is checked against the definition in two ways. For 1 to 4 inputs, the classes found by union-find over the generators of the group (swap two neighbouring inputs, negate one input, negate the output), each applied by the definition, are the same partition as the classes of `canonical` (a test runs all 65536 functions of four inputs). For 1000 random functions of 1 to 6 inputs, every random transform of a function has the canonical form of the function, and the returned transform reaches it.
- The matches are checked against the definition of a match on every function of 1 to 3 inputs in a small library: each returned cell, with its leaves and negations, reproduces the function row by row, and the set of returned cells equals the set found by trying every permutation and negation.
- Library `sky130_fd_sc_hd`, typical corner, 437 cells (`crates/sc-synth/tests/matchlib.rs`). Without patterns, 317 cells are candidates, in 19 NPN classes (1, 2, 5, 4, 5 and 2 classes for 1 to 6 inputs). The smallest inverter is 3.7536 um2, the estimate is 3.7536 um2 for the AND class (the smallest NAND2 or NOR2) and 8.7584 um2 for the XOR class. There are 45 flops, 18 latches, 6 clock gates, 13 three-state cells and 2 tie cells. With the `DONT_USE_CELLS` list of the reference script (`bench/reference/synth.toml`, 36 names of probe cells and multi-power-domain cells), 294 cells are candidates, in the same 19 classes, with 17 latches; none of the listed cells is returned by `matches` for any function of up to 3 inputs, or appears in any other index. The patterns `sky130_fd_sc_hd__lpflow_*` and `sky130_fd_sc_hd__probe*` leave a subset of that candidate set.
- A cell flagged in Liberty and a cell named by the knob are each left out of the classes, the estimate, the inverter choice and the tie choice. Setting the flag on the smallest cell of a class, or naming it, makes the next one first. A test with a flagged cell and a knob together removes both.
- `synth.insert_ties` with `synth.dont_use=["sky130_fd_sc_hd__conb_?"]` on the sky130 library has no tie cell and fails with `APP0901`; a pattern that matches no tie cell changes nothing. A flagged cell named in `tie.cell` is used with `APP0905`; a named cell matched by a pattern is `APP0906`.
- With the patterns `*xor*` and `*xnor*`, a hand-built library is accepted, the XOR price is `None`, the AND price stays and `require` of the XOR function is `SYN0301`. For sky130, the estimate with the smallest AND-class or XOR-class cell left out by the knob equals a scan of the truth tables without that cell.
- Changing the in-negation rule of the match composition, or dropping the Liberty flag from the usability check, makes these tests fail.

## Revisit when

A library with cells of more than six inputs is mapped; those need a decomposition, not a class lookup. The canonical form of six inputs tries 92160 transforms per call, so a measurement on a large design may call for caching it per function or for a faster search than the exhaustive one. A flow needs to keep cells out by function or footprint instead of by name.
