---
title: Scan insertion
description: The scan chain record, the scan rule check and the stitching of the chains, with the choices behind them.
---

## Decision

Scan insertion is a set of steps on the mapped netlist. This page covers three parts: the record that holds the chains, the rule check that says which flops can be scanned, and the stitching that builds the chains. All live in the crate `sc-dft`. The rules and the scan structures come from the scan design chapter of Wang, Wu and Wen [@wang06]: scan cells, scan architectures and scan design rules.

```mermaid
flowchart LR
  map["synth.map with dft.scan"] --> check["dft.check: rules and classes"]
  check --> insert["dft.insert: domains, chains, ports, test signals"]
  insert --> record["SCAN record: ports and chains"]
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

A module that is instantiated more than once is an error: a chain cell is one instance of a cell in one module, so the check needs `design.uniquify` first. The result lists the flops in the order domain (clock port and edge), hierarchy path, instance name, and is the same at any thread count.

### Scale

The check indexes the design in one linear pass, and the rest works on one module at a time. The serial parts are the sorts of the result and the notes, which are the size of the report. Memory is one byte per net for each set of constants, and per task the arrays of the largest module and the clauses of at most 2048 cells.

## The record

The extension `scan` holds what the later steps and the proofs read:

- the test ports: the scan enable, the test mode port when something reads it, and the other ports held in test, each with its value in shift mode, its value in capture mode and, for a port that functional mode holds, its value in functional mode (a held asynchronous reset is free in functional mode, so it has none);
- the chains: name, domain (clock port and edge), partition, the scan in and scan out ends (a port of their own, or a functional port that the chain shares, with the multiplexer in front of a shared output), and the cells in chain order with the scan in pin, the scan out pin, whether the cell inverts and whether it is fixed in a reorder;
- the cells the insertion added, sorted.

The record names design rows by ID, as the clock tree record does, and it is stored as one postcard section. The reader checks the format byte, that the decoded record encodes back to the same bytes, that chain names are unique, and that the lists are sorted; it never allocates by a count read from the file.

A compaction renumbers the rows. A row that is gone stays as the ID `4294967295`, so the chain keeps its length and its order, and the next check names the chain and the position. The transaction hook follows `design.flatten`: the chain cells move to the new instances named `path/name`, found from the recorded hierarchy and the rows the flatten added. Every other edit leaves the record alone. A step that deletes a chain cell or a cell the insertion added, or disconnects a scan pin, is found by the next `dft.check` as an error naming the chain and the position, never as a silent hole. The check also refuses a scannable flop that is in no chain and a cell that is in the chains twice. Whether a link still carries the scan data is the work of the shift proof.

## Stitching

### Decision

`dft.insert` stitches the chains in synthesis, on the mapped netlist, so the netlist that leaves synthesis is scan complete and its timing sees the scan wires. This is the split of the published flow: test-ready mapping, rule check, stitching, then reordering by placement [@wang06]. The mapper has already put each flop on a scan cell, or behind a multiplexer when the library has no scan cell for it, with the scan enable and scan in tied off. Stitching only connects.

1. **Domains.** A domain is a clock port and the edge its flops capture on, from the rule check's trace. With `dft.mix = edges` a domain is a clock port: the falling-edge flops of the clock go before its rising-edge flops, because the data a falling-edge flop hands on is stable at the next rising edge, and no lockup latch is needed. A chain that holds both is recorded with the rising edge, and the rule check accepts falling-edge cells in it only before the rising-edge ones. Mixing clocks needs lockup latches and a multi-clock proof and is not offered (`DFT0030`).
2. **Chains.** A domain gets `dft.chains` chains, or as many as `dft.max_length` needs. The flops are dealt in the order of the rule check (domain, hierarchy path, instance name) in runs, so the lengths differ by at most one, and the order does not depend on the thread count. This follows the balanced chains of the published tool flows [@openroad-dft].
3. **Segments.** The flops of one chain that sit in one module form a segment. A link between two cells in different modules goes up through output ports to the common parent and down through input ports; each boundary gets a port, a pin on the instance and a net of its own, so a module is punched once per link that crosses it. The rule check needs every module to be instantiated once, so a segment belongs to one instance.
4. **Links.** The scan in of a cell takes the scan out of the cell before. A cell that has only a complement output is recorded as inverting; nothing is added to the link. A flop behind a mapping multiplexer takes the link on the multiplexer input and the scan enable on its select; an AND-OR multiplexer also needs the complement of the scan enable, which one inverter per module gives.
5. **Ports.** The scan enable reaches every module that needs it through ports. A port that is named is used as it is; a default name is used only for an input that nothing reads, else another name is taken. The test mode port is created only when something reads it. A chain has ports of its own, or shares a functional input for its scan in, or a functional output for its scan out; a shared scan out gets a multiplexer selected by the scan enable or the test mode. Every port created is a note.
6. **Clock gates.** A gate whose test pin is tied off is wired to the test signal. A gate whose test enable is open in shift stays. Both are counted.
7. **Asynchronous controls.** A set or reset that a top input drives passes the rule check; the record holds that port at the value that makes the control inactive, in shift and in capture. One that logic or a flop drives gets a gate on the test mode (OR for an active-low pin, AND with the complement for an active-high pin), shared by the controls on one net.

The record is written in the same transaction. Nothing here edits the functional logic: with the scan enable at 0 and the test mode at 0 every cell added reduces to a wire or a constant, which the functional proofs read.

### Evidence

The behaviour is held by tests on hand netlists of library-like cells: ten flops with three chains give the lengths 4, 3, 3; a maximum length of 4 gives three chains; two uniquified modules of two flops each give one chain of four cells in two segments with three ports added to each module; a chain through a complement-only cell records one inverting cell; the rule check after the insertion finds no violation in each case. The result is identical at 1 and 8 threads, as the record and the design.

### Scale

The analysis is read only and parallel: one task per segment (costed by its flops) and one per reset fix, in input order. Memory of that part is the plans of the tasks in flight, threads times the largest segment. The edits are serial and edit-sized: one connection per link, one port, pin and net per module boundary a link crosses, one per clock gate and one per reset fix. Their number grows with the flops and the depth of the hierarchy, not with the design. The tables are flat, so the names of new cells and nets, the names of the top module that a test port could clash with, the top ports and the input ports that nothing reads come from reads of the instance, net, pin and port tables. Each read runs in parallel over chunks of 32768 rows of equal cost and joins the small chunk results (a maximum per touched module, a set of names) in row order, so the result is the same at any thread count and the memory is threads times one chunk result. The one serial part left is that join, which is as small as the number of touched modules or of top-module names, and the edits. The namer is the one of the optimiser, `Names` in `sc-db`, which both crates use.

### What would change it

- Measured time of the serial edits on a design of millions of flops, if it is not small beside the analysis, would move the edit lists into per-module batches.
- Mixed clocks need the lockup latches of the published flow and a proof over both clock phases.
- A library with a scan cell whose scan enable has two roles, or with no inverter, AND or OR cell, would need the insertion to read more of the cell.

### Extension points

| Extension | Where it goes |
|---|---|
| Mixed clocks with lockup latches | A third value of `Mix`; the domain key and the record check name the latch. |
| Another test signal for the multiplexer of a shared scan out | A new `TestSignal`; the signal distribution already handles any port. |
| A different chain order inside a domain | The dealing in `insert/domain.rs`; the segments and links follow the order. |

## What would change it

- A library with scan cells that the rules cannot trace (a clock gate whose test pin is a bus, a flop with two clocks) needs the trace to read more of the cell.
- A second clock domain in one chain needs lockup latches and a multi-clock proof; the check would then also trace the opposite edge.
- A measured cost of the per-flop trace on a design of millions of flops would change the cost estimate that orders the tasks (today the cells of the module of the flop).
