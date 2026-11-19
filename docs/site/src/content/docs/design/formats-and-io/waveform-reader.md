---
title: Waveform reader
description: How the tool reads a VCD or FST file for activity and for the sampling of a replay, what it counts, why the VCD reader is our own, and the cost in time and memory.
---

## Decision

The crate `sc-wave` reads a VCD [@ieee1364-2005, clause 18] with a reader of its own and an FST file with the library `wellen` [@wellen]. It never holds the whole trace in memory. The crate has no database.

The VCD reader is ours because the library cannot meet the rules of the repo for readers (never panic on file content, never allocate by a number of the file, nothing skipped without a code, a construct inventory) without a patch of most of its VCD path. The evidence is below.

```mermaid
flowchart LR
  f["VCD file"] --> h["Header: scopes, variables, time scale, table of identifier codes"]
  f --> r["Byte ranges of the body, one scan each, in parallel"]
  h --> r
  r --> c["One state per selected bit and range"]
  c --> j["Join in file order"]
  j --> out["Time at 0, 1, X, Z, unset, toggles, excursions per bit"]
  fst["FST file"] --> p["Passes over chunks of bits (library)"]
  p --> out
```

What it gives:

- **Names.** Every variable keeps the name the file spells, with its escape. A variable is never merged with another: two variables `\q[0]` and `\q[1]` stay two. Every bit has the file form (`top.u.bus[3]`, scopes joined with `.`) and the normalised form of the SAIF reader (`top/u/bus[3]`: the leading `\` of an escaped identifier removed, a `/` or `\` inside a name written `\/` or `\\`). A name with two trailing indices, `\mem[3][0]`, is `top/mem[3][0]` with the bus base `top/mem[3]`, as in SAIF. The bus bit has an index (`u32`; none for a negative index or one above `u32::MAX`, the name still shows it) and `escaped`, true when the brackets belong to an escaped identifier, like `a\[3\]` in SAIF. The test `names_have_the_forms_and_the_bus_bits_of_sc_saif` carries the strings of the SAIF tests. A vector without a range of its width is numbered from 0 at its least significant bit, with a note (`WAV0112`).
- **Activity.** For a window `[begin, end]` in ticks of the file (the whole file by default), each bit has the ticks at 0, 1, X, Z and before its first value, and the counts below. The five times add up to the window for every bit.
- **Time scale.** The unit of the file is resolved to a factor and a power of ten of seconds. A file without a usable one is `WAV0106`, `WAV0107` or `WAV0130` and the times stay in ticks; no unit is assumed.
- **Sampling.** For a clock of one bit, an edge (rising, falling or both) and a list of variables, the value of each bit immediately before each edge, in blocks of `64 x W` cycles as `W` words per bit, a value plane and an unknown plane (X, Z or no value). A change at the time of the edge is not in the sample, which is what a flop captures. This is for the replay of an RTL trace. The pass is serial.

### What a bit counts

A change at a time in `(begin, end]` counts, a change at `end` included (it has no time after it). The value at `begin` is the last value given at or before it; a change at `begin` is that value, with no toggle and no time. A change after `end` is dropped, whether or not the end of the file is known. A value given again is nothing. Several changes of a bit at one time all count, so a glitch inside a time step is a toggle.

| Field | Rule | SAIF field [@ieee1801-2018, p. 522] |
|---|---|---|
| `zero`, `one` | ticks at 0 and 1 | T0, T1 |
| `x`, `z` | ticks at X and Z | TX, TZ |
| `unset` | ticks before the first value of the bit | none: SAIF has no time without a value, so the three times of a SAIF entry do not add up to the duration unless a consumer adds `unset` to TX |
| (none) | contention | TB is 0 |
| `transitions` | 0 to 1 and 1 to 0, and the change from a known value to the other known value across X or Z: 0, X, 1 is one toggle | TC |
| `excursions` | the change back to the same known value after X or Z: 0, X, 0 is one | IG, by a convention of this crate |
| `xz_transitions` | every change with X or Z at either end | none |

A toggle or excursion is counted at the change that completes it, so one that began before `begin` counts when it ends in the window. A bit that has no known value before the X or Z has neither. A `$dumpoff` dumps every variable as X, and the counts include that time; a note (`WAV0139`) gives the periods and their ticks in the window.

The annex defines TC as the number of 0 to 1 plus 1 to 0 transitions [@ieee1801-2018, p. 523] and says nothing about X or Z. It defines IG as the number of inertial glitch edges, the transitions that an inertial delay algorithm cancels [@ieee1801-2018, p. 524], which a trace of values cannot show. So the toggle across X or Z and the excursion are definitions of this crate, chosen so that power from TC counts a real toggle that went through X once, and the return to the same value is kept apart. For a 2-state trace (a simulator that has no X) the fields are exact: no X, no excursion.

## The reader

- **Words.** The file is read through a buffered reader in windows of at most 1 MiB that end after white space, so every word in a window is whole. There is no memory map: a file that is cut while it is read gives an I/O error. A word longer than the window is `WAV0141`.
- **Header.** One pass over the words up to `$enddefinitions $end` builds the scopes, the variables, the time scale and a table from the bytes of an identifier code to the index of a signal. The table is built from the `$var` commands as they are read, so it grows with the header and never with a number of the file. Two variables with one code are aliases of one signal. A size is a limit error above 2^20 bits and a file with more than 2^28 bits is one too (`WAV0141`), so a few bytes cannot ask for gigabytes. Scopes nest to 256.
- **Body.** A word that starts with `#` is a time stamp (unsigned decimal, 64 bits). A word that starts with `b`, `B`, `r`, `R`, `s` or `S` is a value and the next word is its identifier code, whatever the code looks like, so the code `#3` of a vector is no time stamp. A word that starts with `0`, `1`, `x`, `X`, `z` or `Z` is a scalar value and its code. A value shorter than the variable is extended on the left as clause 18 says. Values before the first time stamp are at time 0. A code that no `$var` declares is counted and named, not read (`WAV0138`).
- **Errors.** Faults that leave the stream readable are collected, at most 16, with the byte offset of each; the 17th stops the read (`WAV0144`). Any error makes the result an error. Time stamps that go back are an error (`WAV0137`); equal stamps are fine.
- **Construct inventory.** Every construct of clause 18 is classified as supported, ignored with a note or error in `data/vcd-inventory.tsv` and the table `CONSTRUCTS`; `cargo xtask coverage` checks both against each other and `tests/it/constructs.rs` has a file for every row. The repo does not hold the text of the standard, so the clause numbers are from its published structure, are not checked against the text and have no pages. Forms that SystemVerilog dumps use (`logic`, `int`, `string` and other type words, `struct` and other scope types) are `extra` rows read with a note (`WAV0131`). Extended VCD is `WAV0140`.

## Parallel read and memory

A VCD body is cut into byte ranges. A range starts at a line that starts a time stamp (`#` and digits alone), found by a search from the target size, and ends where the next one starts. Each range is one scan with its own reader and one state per selected bit. The state of a bit that starts a range has no value before the range, so it keeps what the join needs: its first change and the first known value that came after X or Z. The join applies the first change of a range to the state of the ranges before it and adds the rest, in file order. The result is the one of a single read for any cut; a test cuts the files at every word and a generated file at several sizes and thread counts, and the fuzz entry compares a read with cut reads.

A cut is a guess: the word at the start of a range is taken for a time stamp. It is checked at the end of the range before it. If a range has an error, ends inside a command or after a value that waits for its code, or starts with a time stamp below the stamps before it, the whole body is read again by one range, and the result and the errors are those of a serial read. So the errors and the notes are identical at any thread count. A comment or a value code on a line of its own that starts with `#` is the case of the guess that fails; the cost is one more read of a file that is rare.

The target size of a range is the body divided by four times the threads, at least 1 MiB and at most 64 MiB. At most `threads` ranges run at once, in waves; the joins of a wave run over chunks of bits in parallel. The peak is `(threads + 1)` states of 88 bytes per selected bit (one per running range and the one that joins), 64 bytes per bit for the result, 4 bytes per declared code for the slots, the table of the codes and the names, and a window of 1 MiB per thread. It does not grow with the trace. A thread count of 1 is one range and no join. The parts that are serial are the header (one pass over the declarations, in proportion to the header), the scan of the end of the file on opening (the last 1 MiB, then the last 16 MiB, for the last time stamp) and the search for the starts of the ranges (a few bytes each); the scans and the joins are parallel.

An FST is read in chunks of bits, one pass over the file per chunk. Each pass loads the time table of the file (8 bytes per time step) and arrays of 12 bytes per signal of the file, and the library prints a warning on standard output for a VHDL variable type. A file with a large number of time steps costs that memory in every thread.

## Evidence

**Why not the library for VCD.** A review of a reader built on `wellen` 0.25.7 for VCD read the code of the library and found:

- a value change for an identifier that no `$var` declares is dropped without a report, or, when the library chooses its sparse table of codes, makes it panic;
- two adjacent variables with one name and adjacent single indices (`\q[0]`, `\q[1]`, the usual shape of a flattened gate-level netlist) become one derived vector: several changes in a time step are one change, a part without a value is X or 0 and not unset, and more than 65536 parts are wrong;
- a name with several trailing indices is split into array scopes, so `\mem[3][0]` is `top/mem/[3][0]`, not `top/mem[3][0]` of SAIF;
- the table of signals is sized by the largest code value, up to 4 KB per variable when the codes are sparse, and a declared size of 4 billion bits asks for 288 GB with an abort that cannot be caught;
- the file is mapped, and a file that is shortened while it is read ends the process;
- it prints on standard output (a time stamp that goes back), which corrupts the JSON of `--print-output` and the terminal UI;
- it has `assert!` and `unwrap` on file content;
- it has no list of constructs to classify.

A patch would touch the tokenizer, the id table, the signal model and the names, which is most of the VCD path. A reader of our own is smaller than the glue around the patch and meets the rules. Crates that were looked at: the `vcd` crate (MIT) reads and writes one command at a time, with no byte ranges, no limits and no construct classes; it does not give the id table, the activity or the parallel read.

**Tests**, `crates/sc-wave/tests/it/`:

- `activity.rs`, `semantics.rs`: hand-written files with counts worked out from the definitions: buses with X and Z, toggles and excursions across X and Z, a toggle that began before the window, changes at the begin and at the end of the window, a window end when the end of the file is unknown, `$dumpoff`, codes like time stamps, split bits, values before the first stamp, type words of later standards, time scale faults.
- `generated.rs`: a generated file of 9000 bits whose codes include `#0` to `#9` on vectors, read at 1, 2, 3 and 8 threads and five range sizes in four windows, against an oracle that shares no code with the reader.
- `constructs.rs`: one file for each of the 120 rows of the inventory, and a check that rows and cases agree.
- `malformed.rs`: every error code of the reader with the place in its message, the limits, the error list, ranges that split a stamp that goes back.
- `fuzz.rs`: 600 mutated seeds with a fixed generator in CI (a run of 40000 rounds found a stamp that goes back between two ranges of one wave, which has a test now); `cargo xtask fuzz vcd` explores.
- `vcd_fst.rs`: one simulation of a small testbench by Icarus Verilog as VCD and as FST gives the same hierarchy, the same numbers for five windows at 1 and 4 threads and the same sampled cycles.
- Each of these was checked with a mutation that must fail it: the window end, the code taken as a time stamp, the undeclared count, the stamp check across ranges of one wave, the first known value after X at the join, the excursion count, the rule at the begin, the check at the end of a range, the error limit, the width limit, `escaped`, the cut value and `$dumpoff`.

**Measurements**, from the ignored tests of `tests/it/measure.rs` in a release build, on a host of 28 cores shared with other jobs (the load average was 63 to 95, so the times are upper bounds). Peak memory is read from the kernel every 5 ms.

A generated VCD of 100,000 variables (170,000 bits, one in ten a byte) and 5,000 time steps, a change of 10 percent of the variables per step: 50.1 million changes in 280 MiB. Three runs of each, back to back.

| Read | Threads | Wall (s) | CPU (s) | Peak anonymous (MiB) |
|---|---|---|---|---|
| Own reader | 1 | 2.9, 3.0, 4.8 | 2.9, 3.0, 4.9 | 29 to 38 |
| Own reader | 8 | 1.1, 1.1, 1.9 | 7.4, 7.5, 12.3 | 158 to 162 |

At 8 threads the parallel efficiency (CPU time over wall time times threads) is 0.82 to 0.85 and the share of the wall time with exactly one thread running is 0.05 to 0.07. The speed-up over one thread is 2.6 to 2.8. The CPU time at 8 threads is 2.5 times that at one thread although the work is one parse in both; the algorithm does not explain it and it was not isolated, the host being oversubscribed. The peak at 8 threads is `(8 + 1) x 88 x 170,000 = 135 MiB` of states plus 11 MiB of results, as stated above. The memory is in proportion to the selected bits and the threads, not to the file.

For reference, a reader built on the library read the same file in 5.2 to 6.8 s at one thread (42 MiB) and 2.1 to 2.4 s at 8 threads (157 MiB), with every pass parsing the whole file (efficiency 0.64 to 0.85). Those runs were made at a load average of 20 to 60 and not back to back with these, so the comparison is indicative. The own reader parses the file once in total at any thread count.

An FST of a simulation of 5,000 small instances (45,049 bits, 2,000 clock cycles) by Verilator takes 1.44 s at 1 thread (35 MiB) and 0.24 s at 8 threads (67 MiB); it is small and compressed, so a pass costs less than a parse of the VCD.

The trace of the Ibex benchmark is not measured here. The numbers of this page are for the generated file and the Verilator simulation.

## Revisit when

A VCD whose lines that start with `#` are often not time stamps makes the guess of the ranges fail often: cut by a scan for the commands instead. An FST is needed at the rules of the VCD reader (no allocation by a count of the file, no prints, bounded passes): read it with `fst-reader`, the layer under the library, or a patched copy. The activity of a trace of many gigabytes needs the join across files: keep the states per range and join later.
