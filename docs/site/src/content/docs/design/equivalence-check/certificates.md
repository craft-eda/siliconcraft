---
title: Certificates and traces
description: The AIGER 1.9 files of the equivalence checker, the trace format, and the crates that read and write them.
---

The equivalence checker states every claim as an AIGER file that an external checker reads. This page describes the file format, the writer, the trace format and the waveform output of `sc-equiv-aig`.

## Format

The certified format is AIGER 1.9 [@aiger11]. It carries the bad-state section (`B`) and the uninitialised latch, which the miter needs. A file written here holds inputs, latches, outputs, bad-state properties and gates. It never holds a constraint, justice or fairness section, so the header has at most six fields (`M I L O A B`). A latch without an initial value is written with its own literal as the reset literal, the form of AIGER 1.9.

## Reader and writer crate

The reader and the writer are `flussab-aiger` (0BSD, binary and ASCII, reader and writer, version 0.1.1, released September 2024, repository `jix/flussab`, the author of the SAT tools in the same field). Its buffered output type comes from `flussab` (0BSD, version 0.3.1, released November 2023, same repository; the format is stable and the crate has few users beyond this one). We checked the options before writing code:

| Option | Licence | Fit |
|---|---|---|
| `flussab-aiger` | 0BSD | Reads and writes both forms, AIGER 1.9 sections and symbols. Chosen. |
| `aiger` (C library of the format authors) | MIT | Not Rust; it is part of the trusted checker already, so it must not also be our oracle. |
| own writer | n/a | Would be checked only against itself. |

The tests use the `flussab-aiger` reader as the reference reader: every file the writer produces is read back in both forms and compared field by field with the expected numbering.

## Writer guarantees

- Round trip: input, latch, gate, output and bad counts, the initial values, the symbol table and the comment come back unchanged through the reference reader, in both forms.
- No optimisation: no hashing, no folding, no trimming. Every gate of the graph is written, equal gates included.
- Numbering: inputs first, then latches, then gates, each in creation order. A gate writes its larger operand literal first, as the binary form needs.
- Symbols: one line for each named input, latch, output and bad (`i0 name`). A name with a line break is refused with `InvalidInput`, because it would end the symbol line.
- Comment: the fixed text `sc-equiv-aig`. The file holds no time stamp, no host and no path, so the same graph gives the same bytes at every run.

## Traces

A trace is the AIGER witness format [@aiger11], the one the model checking competition uses. The trace check replays it with the simulator `aigsim` of the format authors; the certificate checker (certifaiger) does not read it. Our reader and `eval` follow `aigsim`: leading `c` lines are comments, an initial value that contradicts a reset value is refused, and so is text after the final dot.

```text
1
b0 b3
010
101
000
.
```

The first line is `1`, the second lists the violated bad properties, the third gives the value of every latch before step 0, each following line gives the inputs of one step, and `.` ends the trace. The reader refuses a value other than `0` and `1` (a don't-care `x` is not a full trace), a step of another width, a missing final dot and a first line other than `1`, each with its line number. It never panics on its input.

`eval` runs a graph on a trace. A latch with a reset value starts at it; a free latch takes the trace value. `check_shape` refuses an initial value that contradicts a reset value. The result holds the value of every variable in every step as one bit each, so a bad property, an output or a word of the miter can be read at any step. `Trace::check_shape` refuses a trace with a wrong number of values before the run.

## Waveforms

`write_vcd` writes the values of named signals (lists of literals, least significant bit first) as VCD, one time unit for each step. The writer is the `vcd` crate (MIT, no dependencies, version 0.7.0, last release July 2023, repository `kevinmehall/rust-vcd`, about 300 thousand downloads; the VCD format does not change, so a quiet repository is no risk). We keep it over an own writer because it handles the identifier codes and the header commands, and it adds nothing we do not ask for: no date, so the output is a function of the evaluation and the signal list. After time 0 only the changes are written. A literal that is not in the graph is refused with `InvalidInput`.
