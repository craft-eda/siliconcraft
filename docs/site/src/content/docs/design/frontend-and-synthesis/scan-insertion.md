---
title: Scan insertion
description: The scan chain record, the scan rule check, the stitching of the chains, the proofs of the result, the STIL test protocol and the reorder by placement, with the choices behind them.
---

## Decision

Scan insertion is a set of steps on the mapped netlist. This page covers five parts: the record that holds the chains, the rule check that says which flops can be scanned, the stitching that builds the chains, the proofs that the result computes the same function as before and that every link of every chain shifts, and the STIL test protocol. All but the STIL writer live in the crate `sc-dft`; the writer is `sc-stil`. The rules and the scan structures come from the scan design chapter of Wang, Wu and Wen [@wang06]: scan cells, scan architectures and scan design rules.

```mermaid
flowchart LR
  map["map with scan"] --> check["dft.check: rules and classes"]
  check --> insert["scan pass: domains, chains, ports, test signals"]
  insert --> record["SCAN record: ports and chains"]
  record --> check2["dft.check: rules, record, shift proof"]
  record --> synthcheck["synth.check: functional mode"]
```

## The rules

Each rule has its own code and a count. The check runs with the test ports at fixed values: the scan enable is 1 while a chain shifts and 0 while the capture clock pulses, and the test mode port is 1 for the whole test.

- **Clock.** The clock pin of a scan flop traces back to a top input through buffers, inverters, clock gates that are open in shift and logic that passes the clock under the test constants. A clock from a flop, from logic that does not pass it, from a constant or through a closed gate cannot be driven by a tester. The flop is left out and counted.
- **Asynchronous set and reset.** In shift and in capture the control is inactive, and it is held from outside: it is a top input, or a constant under the test constants. A control driven by a flop or by logic that the constants do not fix could reset the chain while it shifts, so it is an error. the pass `scan` fixes such controls; after it none may be left.
- **Clock gates.** A gate is open in shift when its enable or its test pin is 1. The check counts the gates by what their test pin does: open, tied off (the insertion wires it to the test signal), driven by logic, or missing. Once the design has a record, a gate that is not open is an error.
- **Latches** are counted and are never in a chain.
- **Loops.** A combinational loop stops the propagation of the constants and is an error.

Every flop is scannable or in exactly one class, and each class has its own code, count and first names: left out by the user, uncontrollable clock, no scan cell with `dft.no_scan_twin = exclude`, macro, and latch. Nothing is skipped silently.

## How the rules are checked

The test constants are propagated through the modules in three-valued logic (0, 1, unknown). The top is evaluated from its input ports, each module below from the values its parent gives its input ports: one level of the module tree after the other, the modules of a level in parallel, with arrays sized by the module. The output of a flop, of a latch, of an instance of a module and of a three-state cell stays unknown, so a constant never crosses a module output.

Then each flop is checked on its own, in parallel and costliest module first. The clock is traced back through repeaters, gates and logic, and across module boundaries. A cell on the clock path is transparent when its output follows one input and the other inputs are constant. The asynchronous controls are evaluated in both modes.

Three-valued logic misses constants where unknown values meet again (`x` and `!x`). Only where an unknown net is left on a clock or control path, the cone of the net in its module is encoded as clauses and the solver decides whether the net is constant. A port, a flop output and an instance output are free variables. Each query has its own solver and its own conflict budget, `sat.inproc_conflicts`, never a time limit. A query that is not decided is a warning with a count, and the net stays unknown, so the rule that needed it counts it as not held. A cone of more than 2048 cells is not encoded and counts the same way. So does a cell whose function the encoder cannot read (a truth table of more than six variables, or a graph literal that names a node the function does not have): the query is undecided, never a constant. The evaluators that read the same graph differ on such a literal, and none of them is reachable from a file (the Liberty reader refuses it): the library model reads the node as 0 (`Function::eval`), the three-valued evaluator of the netlist checks reads it as unknown, and the SAT encoders refuse it.

A module that is instantiated more than once is an error: a chain cell is one instance of a cell in one module, so the check needs one instance of each module. The stage `uniquify` of `synthesize` makes it, and a hierarchical netlist that is read in needs the stage `uniquify` named in a window, or `design.flatten`. The result lists the flops in the order domain (clock port and edge), hierarchy path, instance name, and is the same at any thread count.

### Scale

The check indexes the design in one linear pass, and the rest works on one module at a time. The serial parts are the sorts of the result and the notes, which are the size of the report. Memory is one byte per net for each set of constants, and per task the arrays of the largest module and the clauses of at most 2048 cells.

## The record

The extension `scan` holds what the later steps and the proofs read:

- the test ports: the scan enable, whether it is gated by the test mode (a shared scan enable, see Ports below), the test mode port when something reads it, and the other ports held in test, each with its value in shift mode, its value in capture mode and, for a port that functional mode holds, its value in functional mode (a held asynchronous reset is free in functional mode, so it has none);
- the chains: name, domain (clock port and edge), partition, the scan in and scan out ends (a port of their own, or a functional port that the chain shares, with the multiplexer in front of a shared output), and the cells in chain order with the scan in pin, the scan out pin, whether the cell inverts and whether it is fixed in a reorder;
- the cells the insertion added, sorted.

The record names design rows by ID, as the clock tree record does, and it is stored as one postcard section. The reader checks the format byte, that the decoded record encodes back to the same bytes, that chain names are unique, and that the lists are sorted; it never allocates by a count read from the file.

A compaction renumbers the rows. A row that is gone stays as the ID `4294967295`, so the chain keeps its length and its order, and the next check names the chain and the position. The transaction hook follows `design.flatten`: the chain cells move to the new instances named `path/name`, found from the recorded hierarchy and the rows the flatten added. Every other edit leaves the record alone. A step that deletes a chain cell or a cell the insertion added, or disconnects a scan pin, is found by the next `dft.check` as an error naming the chain and the position, never as a silent hole. The check also refuses a scannable flop that is in no chain and a cell that is in the chains twice. Whether a link still carries the scan data is the work of the shift proof (see Proofs).

## Stitching

### Decision

The pass `scan` of `synthesize` (a netlist pass of the runner, after the stage `uniquify`; the parameter `scan` turns on the test-ready mapping and the pass, `scan_ports` names the test ports) stitches the chains in synthesis, on the mapped netlist, so the netlist that leaves synthesis is scan complete and its timing sees the scan wires. This is the split of the published flow: test-ready mapping, rule check, stitching, then reordering by placement [@wang06]. The mapper has already put each flop on a scan cell, or behind a multiplexer when the library has no scan cell for it, with the scan enable and scan in tied off. Stitching only connects.

1. **Domains.** A domain is a clock port and the edge its flops capture on, from the rule check's trace. With `dft.mix = edges` a domain is a clock port: the falling-edge flops of the clock go before its rising-edge flops, because the data a falling-edge flop hands on is stable at the next rising edge, and no lockup latch is needed. A chain that holds both is recorded with the rising edge, and the rule check accepts falling-edge cells in it only before the rising-edge ones. Mixing clocks needs lockup latches and a multi-clock proof and is not offered (`DFT0030`).
2. **Chains.** A domain gets `dft.chains` chains, or as many as `dft.max_length` needs. The flops are dealt in the order of the rule check (domain, hierarchy path, instance name) in runs, so the lengths differ by at most one, and the order does not depend on the thread count. This follows the balanced chains of the published tool flows [@openroad-dft].
3. **Segments.** The flops of one chain that sit in one module form a segment. A link between two cells in different modules goes up through output ports to the common parent and down through input ports; each boundary gets a port, a pin on the instance and a net of its own, so a module is punched once per link that crosses it. The rule check needs every module to be instantiated once, so a segment belongs to one instance.
4. **Links.** The scan in of a cell takes the scan out of the cell before. A cell whose scan out shows the complement of what it takes is recorded as inverting; nothing is added to the link. The inversion comes from the library cell: a scan cell has it in its scan roles, and a flop behind a mapping multiplexer inverts when exactly one of its next state (`next_state : "!D"` of a cell with the state `IQN`) and its output (`QN = !IQ`) is the complement. The polarity of the next state is checked over every value of the other pins and of the state, in two-valued logic: a next state that follows the data pin in both senses, or not at all, or that the library does not give, is `DFT0061`, and one that reads more than 10 other pins is `DFT0063`. A flop behind a mapping multiplexer takes the link on the multiplexer input and the scan enable on its select; an AND-OR multiplexer also needs the complement of the scan enable, which one inverter per module gives.
5. **Ports.** The scan enable reaches every module that needs it through ports. A port that is named is used as it is; a default name is used only for an input that nothing reads, else another name is taken. The test mode port is created only when something reads it. A chain has ports of its own, or shares a functional input for its scan in, or a functional output for its scan out; a shared scan out gets a multiplexer selected by the scan enable or the test mode. The multiplexer drives the net that the port already has, so the port keeps its net and its name in every file written; the driver and the readers of the function move to a new net in front of the multiplexer. A shared scan out whose net also carries an input, an inout or another shared scan out is `DFT0034`. A bit of a vector port can be shared as `name[bit]`. Every port created is a note.

   The scan enable can share an existing input too (`shared_scan_enable`, with a test mode port). The scan enable inside the design is then the AND of the test mode and that input, from one library AND cell that the record lists as inserted; the cells and the gates read the output of the AND, never the input. The record names the input as the scan enable port and marks it gated. Why this keeps functional mode exact: with the test mode at 0 the AND is 0 whatever the input does, so every scan cell reads as its plain flop, every multiplexer in front of a flop passes the data and the output multiplexer of a shared scan out passes the function. The input itself stays a functional port, free in functional mode, so nothing about the golden design changes. The output multiplexer is selected by the inner scan enable and not by the test mode: it passes the function whenever the test mode is 0 and also in capture, where the tester compares the outputs. In shift the test mode is 1, so the input is the scan enable of the tester. The values of the record are: input free, 1 and 0 in functional, shift and capture mode; test mode 0, 1 and 1. A shared scan enable without a test mode is `DFT0060`. What would change it: a library without an AND cell (`DFT0037`), or a design whose test mode is not a port.
6. **Clock gates.** A gate whose test pin is tied off is wired to the test signal. A gate whose test enable is open in shift stays. Both are counted. The mapping with `scan` on chooses a clock gate cell with a test pin whenever the libraries have one for the edge, with the pin tied to its inactive value, so the gate is one that this step can wire; when the libraries have none, the mapping keeps the cheapest cell and says so (`SYN1311`), and the rule check then reports the closed gate.
7. **Asynchronous controls.** A set or reset that a top input drives passes the rule check; the record holds that port at the value that makes the control inactive, in shift and in capture. One that logic or a flop drives gets a gate on the test mode (OR for an active-low pin, AND with the complement for an active-high pin), shared by the controls on one net.

The record is written in the same transaction. Nothing here edits the functional logic: with the scan enable at 0 and the test mode at 0 every cell added reduces to a wire or a constant, which the functional proofs read.

### Evidence

The behaviour is held by tests on hand netlists of library-like cells: ten flops with three chains give the lengths 4, 3, 3; a maximum length of 4 gives three chains; two uniquified modules of two flops each give one chain of four cells in two segments with three ports added to each module; a chain through a complement-only cell records one inverting cell; a plain flop behind its multiplexer with the next state `!D` and `QN = IQN` records an inverting cell, one with both `Q` and `QN` takes `Q`, and one whose next state does not read the data pin, or reads 11 other pins, is an error; the rule check after the insertion finds no violation in each case. The result is identical at 1 and 8 threads, as the record and the design.

### Scale

The analysis is read only and parallel: one task per segment (costed by its flops) and one per reset fix, in input order. Memory of that part is the plans of the tasks in flight, threads times the largest segment. The edits are serial and edit-sized: one connection per link, one port, pin and net per module boundary a link crosses, one per clock gate and one per reset fix. Their number grows with the flops and the depth of the hierarchy, not with the design. The tables are flat, so the names of new cells and nets, the names of the top module that a test port could clash with, the top ports and the input ports that nothing reads come from reads of the instance, net, pin and port tables. Each read runs in parallel over chunks of 32768 rows of equal cost and joins the small chunk results (a maximum per touched module, a set of names) in row order, so the result is the same at any thread count and the memory is threads times one chunk result. The one serial part left is that join, which is as small as the number of touched modules or of top-module names, and the edits. The namer is the one of the optimiser, `Names` in `craft-db`, which both crates use.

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

## Proofs

### Decision

Two proofs cover the scanned netlist. Neither trusts the stitching.

**Functional mode** (`synth.check`, and the check inside `map` stage). The netlist is read as the design without test: the scan enable, the test mode and the other test ports are held at their functional values, taken from the record, so a scan cell reads as its plain flop and a multiplexer of the test-ready mapping reads as a wire. The golden side does not change. The ports that only carry test signals do not exist on the golden side, so the import leaves them out (a shared port is a functional port that the golden side has, so it is never left out; the trace of the data on a shared scan out starts at the data input of its multiplexer): the scan in and scan out ports, the ports the pass `scan` punched through the hierarchy, and the test ports that are constants. They are found from the record, by following each scan in pin and each scan out port through ports and instance pins, so a port that a user added is never left out by its name. A left out input reads as its constant, or as 0 for scan data. Because 0 would hide a functional dependence, such an input may be read only by scan in pins, by the cells the insertion added and by test ports of child modules; any other reader is an error naming the port. The constants apply only to the ports that derive from the record's test constants, not to tie-offs of the design, and not to a module with several instances; a left out output is not made, so anything that reads a net it drives is an error. Then each cell that the record lists as added (multiplexers, select inverters, reset fixes, the output multiplexer of a shared scan out) is resolved under the functional constants in three-valued logic: it must give a constant, or a wire (its function over the inputs the constants leave open is one of them), or drive only scan in pins and scan out ports. A cell that does not is an error naming the cell. This resolution is bookkeeping that the check trusts. The external sign-off does not read the record and covers it. A design without a record is read as before.

A test port that the golden side has too is held at its functional value on both sides. This is the case for an RTL test enable that already drives the test pin of a clock gate and that the user names as the scan enable or as the test mode: the golden side has the port, free, and the netlist side reads it as 0, so without the hold every flop behind the gate would differ. The check reads the port as the constant in the netlist and in the golden design, so the claim is equality while the port is at that value; `SYN1310` lists each port and the output `held_test_ports` of `synth.check` carries them. A test port that only the netlist has keeps the behaviour above.

**Shift** (`dft.check`, after the insertion and after every step that edits a chain). A chain of `n` cells has `n + 1` links: the way into each cell, and the way from the last cell to the scan out port. Under the shift constants (scan enable 1, test mode 1, resets inactive; a gated scan enable has the input at 1 and the AND resolves to 1) each link is proved in two parts. The data part: the net at the scan in pin of the cell carries the value of the scan out pin of the cell before (for the first cell the scan in port; at the end the scan out port carries the last cell). Buffers and multiplexers that the constants resolve may sit on the way, and a cell is encoded only over the inputs its function still reads with the known inputs at their values, so the functional cone behind the multiplexer of a flop is not part of the link; an inverter the record does not name makes the link differ, and the message says the value arrives inverted. The cell part: after a clock edge the scan out pin shows the value at the scan in pin, with the inversion the record names. The next state of the flop comes from the function of its library cell, so this proves that the cell takes its scan in pin when it shifts and that the recorded inversion is the one of the cell. A resize inside the scan family keeps both parts. A cut link, a swapped pin, a deleted cell and a wrong inversion each give an error that names the chain and the position.

The proof of one link propagates the shift constants (three-valued, as in the rule check). Where the two sides are then the same literal the link is proved. Otherwise the cone below both sides is encoded as clauses (a known net is a constant, a port, a flop output and a net nothing drives are free variables, and a pin of a module is followed through its instance, so a link may cross any number of module boundaries) and the solver is asked whether the two can differ [@minisat03]. The budget is `sat.inproc_conflicts`, counted in conflicts. A refuted link fails the step. A link that is not decided (the budget, or a cone of more than 2048 cells) is a warning and a count, and never fails the step.

### Evidence

Tests on hand netlists and on the sky130 flow: every link of a stitched chain proves, through scan cells, through complement-only cells (inverting in front of the state, as the cells of ASAP7, and behind it), several in a row and mixed with plain cells, and through multiplexers, also when the functional cone of the multiplexer has more cells than the cone limit, across modules and with a shared scan out; a buffer in a link and a resized flop still prove; an inverter in a link, a swapped pair of scan in pins, a scan out port that the last cell does not drive, a wrong recorded inversion and a flop whose scan enable is not the test signal are each refuted at the right position. A link that needs the solver (absorption, `q & (q | d)`) is proved with the normal budget and is undecided with a budget of 0. The report is the same at 1 and 8 threads. In functional mode the stitched netlist has the registers of the netlist without scan and proves; a multiplexer whose select is moved onto a functional net is an error naming the cell.

Measured on the corpus flow of `ibex.minimal` (`cargo xtask bench corpus synth --variant ibex.minimal --set corpus.scan=true (the switch of the runner, which runs `synthesize` with `scan`) --threads N`, with `--kit asap7` for ASAP7; four chains on the shared ports of `bench/corpus/scan.toml`). The step is `dft_check_after`, the check after the insertion; the runs at 8 and 1 threads ran back to back.

| Kit | Flops | Links | Proved | Undecided | 8 threads: wall / CPU | 1 thread: wall / CPU | Load average (8, then 1 thread) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| sky130 | 1967 | 1971 | 1971 | 0 | 0.21 s / 0.11 s | 0.21 s / 0.10 s | 1.8, 1.8 |
| ASAP7 | 1967 | 1971 | 1971 | 0 | 0.21 s / 0.18 s | 0.21 s / 0.15 s | 6.0, 6.8 |

The ASAP7 cells are plain flops with an asynchronous reset behind their multiplexer, whose state is `IQN` with the next state `!D`: every cell link proves with the recorded inversion, and with the cut-down encoding a link is a few clauses, so the step at both thread counts is the start-up of the command. On sky130 the links are proved again at every later check of the place-and-route flow (`cargo xtask bench corpus pnr --variant ibex.minimal --set corpus.scan=true (the switch of the runner, which runs `synthesize` with `scan`)`, reorder off): 1971 of 1971 after the netlist, after placement and at sign-off.

### Scale

The links are proved in parallel, costliest first (the cost is the size of the module of the cell, which bounds the cone and is only a sort key). The index of a cone is a hash map of its own nets, never an array of the design. Memory is the threads times the clauses of the largest cone (at most 2048 cells), plus one byte per net for the constants. The serial part is one read of the record per link, to list the links in record order; it is the size of the record. The cells of the record are resolved in parallel, and the readers of an output that needs them come from two parallel scans of the pin and port tables that keep only the rows on those nets. The results are read in record order, so they are the same at any thread count.

### What would change it

- A chain across clock domains, which needs lockup latches and a proof over both clock phases.
- A measured cost of the proof on a design with millions of links would turn the cone limit into a size that is measured per design, or share one solver per module.
- A design whose scan data runs through logic that the constants do not resolve (a buffer tree from a repair step is fine; a gate is not) would need the trace of the test ports to follow that logic.
- A resolved cell that the external sign-off finds wrong would move the resolution from bookkeeping into a proof.

## STIL test protocol

### Decision

`io.write_stil` writes the test protocol of the chains in the record as STIL, the text form that tools which make test patterns read: IEEE Std 1450-1999 [@stil1450] with the design statements of IEEE Std 1450.1-2005 [@stil14501]. It is the hand-off to such a tool; no patterns are written. The model and the writer are the narrow crate `sc-stil`, which has no database; `sc-dft` maps the record and the netlist to that model (`sc_dft::stil::protocol`), and `io.write_stil` in `sc-cmd-synth` writes the file.

The header is `STIL 1.0 { Design 2005; }`. The file has:

- `Signals`: one for each port bit of the top module, with its direction, and `SignalGroups` `_pi` (inputs), `_po` (outputs), `_si` (scan ins) and `_so` (scan outs).
- `Timing`: one waveform table. A vector applies the inputs at time 0, compares the outputs at a quarter of the period and pulses a clock from a half to three quarters of the period, so a scan out is read before the clock edge that moves the data on. The period is the knob `dft.test_period_ns`; times are whole picoseconds, rounded down.
- `ScanStructures`: per chain its length, scan in, scan out, scan enable (a 1450.1 statement), clock and cells in order. A `!` before a cell name means the scan data is inverted between the cell before it (the scan in, for the first cell) and that cell; `ScanInversion` of the chain is the inversion between scan in and scan out. The `inverted` flag of the record is the inversion from the scan in to the scan out of a cell; the function of the scan out pin says which part of it is behind the state (`QN = IQN` shows the state, so the inversion of a cell with the next state `!D` is in front of it). A scan out pin that is gone is `DFT0002`; one on no library cell, not a pin of its library cell, or with a function that is missing or not the state or its complement is `DFT0062`, and no protocol is written. An inversion behind the state of a cell puts a `!` on the cell after it, one in front of the state puts a `!` on the cell itself (also on the first cell), two on one cell cancel, and `ScanInversion` is the parity of all inversions on the chain, 0 or 1. The inversion behind the state of the last cell shows only in `ScanInversion`. The placement follows `ScanStructures` of IEEE Std 1450-1999 [@stil1450].
- `MacroDefs` `test_setup`: every scan clock at 0, the scan enable at 0, and the test mode and each held port at its value in shift, so an asynchronous reset that a top input drives is inactive.
- `Procedures` `load_unload`: the scan enable at 1, the held ports whose capture value differs back at their shift value, then one `Shift` vector in which `_si` and `_so` take the scan data and every scan clock of the record pulses. All scan clocks pulse in the one vector, so chains of different clocks shift together.
- `Procedures` `capture_<clock>`, one for each scan clock: a vector that forces `_pi` and compares `_po`, then a vector with the scan enable at 0, every held port at its capture value and one pulse of that clock. With one clock the procedure `capture` is written as well, with the same vectors. The group names `_pi` and `_po` are a convention of the written subset, not keywords of the standard.

A chain with falling-edge cells before rising-edge cells in one clock (`dft.mix = edges`) shifts correctly with this pulse; a test runs it.

The text is canonical. Signals, groups, chains, blocks and the assignments of a vector are in name order, cells and vectors in their order, every name is quoted and every time is exact, so the text is the same at any thread count. The names `test_setup` and `load_unload` are the names that tools look for; STIL does not fix them.

### The crate

The crates.io index was searched on 2026-11-22 for `stil`, `ieee1450`, `standard test interface language` and `stil scan atpg`. The one crate named `stil` (0.4.3) makes static site indexes and has nothing to do with the format; no other result reads or writes STIL. So the model, the writer and the test parser are ours, and have no dependency, so there is nothing for the licence check to pass. The writer names, for each block, the standard it follows (1450-1999, or 1450.1 for the design statements: `Design 2005` and `ScanEnable`). It gives no clause numbers, because the standard text was not at hand when it was written.

### Evidence

No STIL reader is available to us. Three checks stand in for one:

- A test parser of the written subset (`sc_stil::testing`, behind the feature `testing`) reads the text back. It refuses anything outside the subset, and it checks that the groups are those of the signals and chains and that each `ScanLength` is the number of cells. The parser reads a `!` as the inversion of the cell before it (on the first cell, as the inversion in front of its state) and `ScanInversion` as the inversion of the last cell; the canonical form of the model moves an inversion in front of the state of any other cell to the cell before, where the `!` says the same. The test `stil_round_trips_through_the_test_parser` shows the model read back equals the model written, in canonical order.
- A golden file of a two-chain design (`crates/sc-dft/tests/golden/two_chains.stil`) holds the text as a whole.
- The shift simulation (`crates/sc-dft/tests/it/shift_sim.rs`) loads, shifts and unloads 100 random patterns with a fixed seed through the netlist, driven by the parsed `load_unload` and `test_setup`. The netlist side is the flat netlist of `sc-replay` with a zero-delay evaluation of the library functions. The expected values come from the parsed protocol only: the order of the cells and the `!` marks. After the load the state of every cell holds its pattern bit; during the unload the scan out shows the bits, inverted as the marks and `ScanInversion` say. Through cells with only a complement output, inverting behind the state or in front of it, the run is clean; a flipped mark at any one cell, and a held reset missing from `test_setup`, each fail it. A second test, `the_marks_give_the_stored_state_of_every_cell`, compares the state of every cell in the netlist with the value the parsed protocol gives it (the scan in data with the marks applied cumulatively), so a `!` on the wrong cell fails it.

### Scale

The writer is linear in the size of the protocol. The map from the record is linear in the chain cells, plus the module index of the rule check (built in parallel), and serial otherwise: it is the size of the record and the port list.

### What would change it

- An external STIL reader, or the input rules of the tool that makes the patterns, that rejects a statement we write: the writer would follow the tool, and the guide would name the level of the file.
- A chain across clocks with lockup latches: the shift vector and the `!` marks would need the clock phase of each segment.
- Patterns written by this tool (a `Pattern` block) would add a section; the procedures would stay.
- A tester that needs another waveform (the clock rising at the vector start, or an output strobe at another time) would make the four times of the waveform table knobs.

## Reorder by placement

### Decision

`dft.reorder` shortens the scan wires once the cells are placed: it runs after the second global placement and the pin placement, and before the first repair, so the repair buffers the final scan wires. This is the published second half of the flow, reordering by physical design information [@hirech98; @gupta05]. It needs a flat, placed design (`DFT0051`, `DFT0052`) and the record. The knobs are `dft.reorder` and `dft.reorder_rebalance`, both on, with the provenance `proposed`.

The cost of a link is the Manhattan distance from the scan out pin of a cell to the scan in pin of the next one. The scan wirelength of a chain adds its links, with the scan in port at the start and the scan out port at the end.

1. **Rebalance.** The chains that share a partition and an edge form a group. The free cells of the group are cut into clusters by position, by recursive bisection by cell count along the longer side of the box, so each cluster has the size of the chain it goes to. The clusters go to the chains of their size by the Hungarian method [@kuhn55; @munkres57] on the distance from the centre of the cluster to the scan in and scan out ports of the chain. The chain lengths do not change, and a cell never leaves its group, so the domains and the `dft.max_length` bound hold. A group keeps its chains unless the rebalanced chains are shorter in total.
2. **Order.** Each chain is a path from its scan in end to its scan out end. The path starts as a nearest neighbour path from the scan in end [@hirech98], then 2-opt and Or-opt moves on a list of the 8 nearest cells of each cell improve it, first improvement, until no move shortens it [@gupta05]. The search measures the distance between cell centres (the middle of the scan in and scan out pin), which is symmetric; the new order is taken only when its exact length, scan out pin to scan in pin, is shorter than the old one. So a chain keeps its order unless the new order is shorter. A cell of a library without pin shapes counts from its instance origin, and the step counts and names such cells (`DFT0057`).
3. **Fixed parts.** A cell that the record marks fixed stays at its place: the falling-edge cells in front of the rising-edge cells (`dft.mix = edges`, recorded by the pass `scan`) and the cell in front of a shared scan out. The free cells between two fixed cells, or between a fixed cell and an end, form a path of their own with the fixed cells as its ends.
4. **Rewire.** The scan in pin of each cell whose predecessor changed takes the net of the scan out pin of its new predecessor; the first cell takes the net of the scan in port; the scan out port moves to the net of the new last cell. A buffer whose output has no load left after that is removed with its net, and each is counted (`DFT0055`). Links carry no inverters: the shift proof refutes an inverter that the record does not name, so there is no inversion to recompute, and the inversion of each cell is a property of the cell. The record is written in the same transaction. `dft.check` then proves every link again.

With `dft.reorder` off the step changes nothing and reports the scan wirelength (`DFT0053`), so a flow can compare runs.

### The algorithm and the crates

The assignment is `pathfinding::kuhn_munkres_min` (`pathfinding` 4.16.0), the solver of `sc-place` and `sc-pins`; the design page of the pin assignment compares it with the Jonker-Volgenant solver [@jv87] and keeps it, so this step does the same and adds no dependency to the workspace. The neighbour lists come from an R-tree, `rstar` 0.13.0, which `sc-cts` and `sc-route` use [@rstar-013]. The R-tree ranks by Euclidean distance, which only orders the candidates; moves are judged by the exact Manhattan change. The crates.io index was searched on 2026-11-22 for `tsp`, `2-opt`, `or-opt` and `travelling salesman`. The maintained results do not fit: `travelling_salesman` (last release 2022) works on whole matrices and closed tours, and `tsp-ils` (2026) is a closed-tour solver; neither has fixed ends, fixed cells, a symmetric start from a port, or a guarantee that the result does not depend on the thread count. The search is therefore ours, about 250 lines in `crates/sc-dft/src/reorder.rs`.

### Evidence

Tests on hand netlists placed on a grid (`crates/sc-dft/tests/it/reorder.rs`): a chain of 64 cells placed in random order on an 8 by 8 grid is brought within 5 % of the snake path, the shortest path; a chain already on the snake path is kept (`DFT0054`); a falling-edge cell far from the others stays first; the cell in front of a shared scan out stays last; two chains whose cells interleave in space are split by position and keep their lengths; cells of two clocks never cross; a buffer on a rewired link is removed; the plan is the same at 1 and 8 threads, also for one group of 16 chains; the shift proof passes after the reorder and the record equals the plan. Each of these fails when the matching part of the code is removed. The same command on a placed sky130 netlist (`crates/sc-app/tests/it/dft_reorder.rs`) shortens a hand chain and reports the same length in `dft.report`.

### Scale

The plan is read only and parallel: the rebalance runs for each group and the order for each chain, in `try_map_costed` with the cost cells times the candidate list, in record order. Every array of a task is sized by its own chain or group. Memory is threads times the largest chain (its R-tree, candidate lists and path, about 150 bytes a cell) or group (two copies of its free cells, 24 bytes a cell, in the bisection). The bisection of a group is parallel inside: it runs level by level, each block of a level is cut by one task and each sort is the stable parallel sort of the kernel, so a design with one clock and many chains is not serial. The assignment of a size class is serial and cubic in the chains of that size, which is small beside the cells. One chain is one task, so a design with one chain for each domain is serial in its longest chain: the nearest neighbour path is inherently ordered. The serial part is the rewire, one edit for each link whose predecessor changed; the read of the record and one comparison for each group and chain are small beside the chains. The buffers on the old links are found by a walk back from each changed scan in pin along the link nets, and the loads of the nets on that walk are counted by one parallel read of the net column of the pin table; no instance of the module is visited. The phases of the step (`plan`, `apply`) give the wall and CPU time of each for the efficiency of the parallel part.

### The DEF scan chains

`io.write_def` writes the record as `SCANCHAINS`. A flop with a multiplexer in front of it (`dft.no_scan_twin = mux`) is an `ORDERED` list of two items, the multiplexer (scan data input to output) and the flop (data pin to scan out pin), the textbook use of `ORDERED`, so a placer keeps the pair together. Every component and pin written is a pin of that component. A multiplexer that does not drive its flop is `DFT0059`.

### What would change it

- A measurement on the corpus in which the scan wirelength does not go down, or the routed wirelength, the setup slack or the number of hold buffers get worse, would turn `dft.reorder` off by default.
- A single chain of millions of cells would need the path cut into windows with fixed ends, ordered in parallel, and the nearest neighbour start replaced by a space filling curve.
- A shorter order for a chain after clock tree synthesis, where a link between two clock subtrees costs skew, would add that cost to the distance.
- A cell behind a multiplexer of the test-ready mapping has its scan in on the multiplexer; if the multiplexer is placed far from the flop, the middle of the two pins is a poor centre and the search would use the multiplexer position.

### Extension points

The distance is one function (`manhattan` between pin points) and the fixed cells are one flag of the record, so a weighted link or a cell that may not move are changes in one place. The rewire reads a plan of pin and source pairs, so another way to connect (a lockup latch on a link) adds a step to the plan.

## What would change it

- A library with scan cells that the rules cannot trace (a clock gate whose test pin is a bus, a flop with two clocks) needs the trace to read more of the cell.
- A second clock domain in one chain needs lockup latches and a multi-clock proof; the check would then also trace the opposite edge.
- A measured cost of the per-flop trace on a design of millions of flops would change the cost estimate that orders the tasks (today the cells of the module of the flop).
