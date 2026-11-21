---
title: Scan insertion
description: The scan chain record and the scan rule check, how the rules are checked and why the record names rows by ID.
---

## Decision

Scan insertion is a set of steps on the mapped netlist. This page covers the first two parts: the record that holds the chains and the rule check that says which flops can be scanned. Both live in the crate `sc-dft`. The rules and the scan structures come from the scan design chapter of Wang, Wu and Wen [@wang06]: scan cells, scan architectures and scan design rules.

```mermaid
flowchart LR
  map["synth.map with dft.scan"] --> check["dft.check: rules and classes"]
  check --> record["SCAN record: ports and chains"]
  record --> check2["dft.check: rules and record"]
```

## The rules

Each rule has its own code and a count. The check runs with the test ports at fixed values: the scan enable is 1 while a chain shifts and 0 while the capture clock pulses, and the test mode port is 1 for the whole test.

- **Clock.** The clock pin of a scan flop traces back to a top input through buffers, inverters, clock gates that are open in shift and logic that passes the clock under the test constants. A clock from a flop, from logic that does not pass it, from a constant or through a closed gate cannot be driven by a tester. The flop is left out and counted.
- **Asynchronous set and reset.** In shift and in capture the control is inactive, and it is held from outside: it is a top input, or a constant under the test constants. A control driven by a flop or by logic that the constants do not fix could reset the chain while it shifts, so it is an error. `dft.insert` fixes such controls; after it none may be left.
- **Clock gates.** A gate is open in shift when its enable or its test pin is 1. The check counts the gates by what their test pin does: open, tied off (the insertion wires it to the test signal), driven by logic, or missing. Once the design has a record, a gate that is not open is an error.
- **Latches** are counted and are never in a chain.
- **Loops.** A combinational loop stops the propagation of the constants and is an error.

Every flop is scannable or in exactly one class, and each class has its own code, count and first names: left out by the user, uncontrollable clock, no scan cell with `dft.no_scan_twin = exclude`, macro, and latch. Nothing is skipped silently.

## How the rules are checked

The test constants are propagated through the modules in three-valued logic (0, 1, unknown). The top is evaluated from its input ports, each module below from the values its parent gives its input ports: one level of the module tree after the other, the modules of a level in parallel, with arrays sized by the module. The output of a flop, of a latch, of an instance of a module and of a three-state cell stays unknown, so a constant never crosses a module output.

Then each flop is checked on its own, in parallel and costliest module first. The clock is traced back through repeaters, gates and logic, and across module boundaries. A cell on the clock path is transparent when its output follows one input and the other inputs are constant. The asynchronous controls are evaluated in both modes.

Three-valued logic misses constants where unknown values meet again (`x` and `!x`). Only where an unknown net is left on a clock or control path, the cone of the net in its module is encoded as clauses and the solver decides whether the net is constant. A port, a flop output and an instance output are free variables. Each query has its own solver and its own conflict budget, `sat.inproc_conflicts`, never a time limit. A query that is not decided is a warning with a count, and the net stays unknown, so the rule that needed it counts it as not held. A cone of more than 2048 cells is not encoded and counts the same way.

A module that is instantiated more than once is an error: a chain cell is one instance of a cell in one module, so the check needs `synth.uniquify` first. The result lists the flops in the order domain (clock port and edge), hierarchy path, instance name, and is the same at any thread count.

### Scale

The check indexes the design in one linear pass, and the rest works on one module at a time. The serial parts are the sorts of the result and the notes, which are the size of the report. Memory is one byte per net for each set of constants, and per task the arrays of the largest module and the clauses of at most 2048 cells.

## The record

The extension `scan` holds what the later steps and the proofs read:

- the test ports: the scan enable, the test mode port when something reads it, and the other ports held in test, each with its value in functional, shift and capture mode;
- the chains: name, domain (clock port and edge), partition, the scan in and scan out ends (a port of their own, or a functional port that the chain shares, with the multiplexer in front of a shared output), and the cells in chain order with the scan in pin, the scan out pin, whether the cell inverts and whether it is fixed in a reorder;
- the cells the insertion added, sorted.

The record names design rows by ID, as the clock tree record does, and it is stored as one postcard section. The reader checks the format byte, that the decoded record encodes back to the same bytes, that chain names are unique, and that the lists are sorted; it never allocates by a count read from the file.

A compaction renumbers the rows. A row that is gone stays as the ID `4294967295`, so the chain keeps its length and its order, and the next check names the chain and the position. The transaction hook follows `design.flatten`: the chain cells move to the new instances named `path/name`, found from the recorded hierarchy and the rows the flatten added. Every other edit leaves the record alone. A step that deletes a chain cell or a cell the insertion added, or disconnects a scan pin, is found by the next `dft.check` as an error naming the chain and the position, never as a silent hole. The check also refuses a scannable flop that is in no chain and a cell that is in the chains twice. Whether a link still carries the scan data is the work of the shift proof.

## What would change it

- A library with scan cells that the rules cannot trace (a clock gate whose test pin is a bus, a flop with two clocks) needs the trace to read more of the cell.
- A second clock domain in one chain needs lockup latches and a multi-clock proof; the check would then also trace the opposite edge.
- A measured cost of the per-flop trace on a design of millions of flops would change the cost estimate that orders the tasks (today the cells of the module of the flop).
