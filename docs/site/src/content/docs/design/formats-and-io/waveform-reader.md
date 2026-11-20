---
title: Waveform reader
description: How the tool reads a VCD or FST file for activity and for the sampling of a replay, what it counts, why both readers are our own code or our own copy, and the cost in time and memory.
---

## Decision

The crate `sc-wave` reads a VCD [@ieee1364-2005, clause 18] with a reader of its own and an FST file with a pinned copy of `fst-reader` [@fst-reader] whose read path we changed (`third-party/fst-reader`, every change listed in its `UPSTREAM.md`). It never holds the whole trace in memory. The crate has no database and no other library for waveforms.

Both readers are ours because the libraries cannot meet the rules of the repo for readers (never panic on file content, never allocate by a number of the file, never print, nothing skipped without a code) without a patch of most of their read path. For VCD the patch is larger than a new reader. For FST the decoding is sound and kept, and the read path around it is changed. The evidence is below.

```mermaid
flowchart LR
  f["VCD file"] --> h["Header: scopes, variables, time scale, table of identifier codes"]
  f --> r["Byte ranges of the body, one scan each, in parallel"]
  h --> r
  r --> c["One state per selected bit and range"]
  c --> j["Join in file order"]
  j --> out["Time at 0, 1, X, Z, unset, toggles, excursions per bit"]
  fst["FST file"] --> m["Header blocks once: geometry, hierarchy, blackouts, data sections"]
  m --> p["Passes over chunks of bits, each loading the data of its signals"]
  p --> out
  out --> s["Sampling: one pass per chunk of bits, planes of 64 x W cycles"]
```

What it gives:

- **Names.** Every variable keeps the name the file spells, with its escape. A variable is never merged with another: two variables `\q[0]` and `\q[1]` stay two. Every bit has the file form (`top.u.bus[3]`, scopes joined with `.`) and the normalised form of the SAIF reader (`top/u/bus[3]`: the leading `\` of an escaped identifier removed, a `/` or `\` inside a name written `\/` or `\\`). A name with two trailing indices, `\mem[3][0]`, is `top/mem[3][0]` with the bus base `top/mem[3]`, as in SAIF. The bus bit has an index (`u32`; none for a negative index or one above `u32::MAX`, the name still shows it) and `escaped`, true when the brackets belong to an escaped identifier, like `a\[3\]` in SAIF. The test `names_have_the_forms_and_the_bus_bits_of_sc_saif` carries the strings of the SAIF tests. A vector without a range of its width is numbered from 0 at its least significant bit, with a note (`WAV0112`). An FST spells a variable and its index in one name (`cnt[3:0]`): a trailing `[i]` or `[msb:lsb]` that matches the width is the range, as in the VCD `$var`; an escaped name keeps its brackets.
- **Activity.** For a window `[begin, end]` in ticks of the file (the whole file by default), each bit has the ticks at 0, 1, X, Z and without a value (before its first value, and while the dump is off), and the counts below. The five times add up to the window for every bit.
- **Time scale.** The unit of the file is resolved to a factor and a power of ten of seconds. A file without a usable one is `WAV0106`, `WAV0107` or `WAV0130` and the times stay in ticks; no unit is assumed.
- **Sampling.** For a clock of one bit, an edge (rising, falling or both) and a list of variables, the value of each bit immediately before each edge, in blocks of `64 x W` cycles as `W` words per bit, a value plane and an unknown plane (X, Z or no value). A change at the time of the edge is not in the sample, which is what a flop captures. This is for the replay of an RTL trace. The bits are cut into chunks and each chunk is one pass, in parallel (see "Sampling").

### What a bit counts

A change at a time in `(begin, end]` counts, a change at `end` included (it has no time after it). The value at `begin` is the last value given at or before it; a change at `begin` is that value, with no toggle and no time. A change after `end` is dropped, whether or not the end of the file is known. A value given again is nothing. Several changes of a bit at one time all count, so a glitch inside a time step is a toggle.

| Field | Rule | SAIF field [@ieee1801-2018, p. 522] |
|---|---|---|
| `zero`, `one` | ticks at 0 and 1 | T0, T1 |
| `x`, `z` | ticks at X and Z | TX, TZ |
| `unset` | ticks without a value: before the first value of the bit, and while the dump is off | none: SAIF calls such time unknown and has no field for it, so the times of a SAIF entry do not add up to the duration; the probabilities are `T1 / (T0 + T1)` |
| (none) | contention | TB is 0 |
| `transitions` | 0 to 1 and 1 to 0, and the change from a known value to the other known value across X or Z: 0, X, 1 is one toggle | TC |
| `excursions` | the change back to the same known value after X or Z: 0, X, 0 is one | none: it is not IG |
| `xz_transitions` | every change with X or Z at either end | none |

A toggle or excursion is counted at the change that completes it, so one that began before `begin` counts when it ends in the window. A bit that has no known value before the X or Z has neither.

A `$dumpoff` of a VCD, and a blackout of an FST, mark the periods in which the dump is off. IEEE Std 1364-2005 lists every variable as X when dumping stops, which says that dumping stopped, not that the values are X. So the values of a `$dumpoff` command are not read (in an FST: the changes to X at the time of a blackout that turns the dump off, which a simulator writes for every variable), and the time of the period is `unset`, like the time before a first value, and is not X time. The value that ends the period is no toggle, and the last known value before it stays for the excursions after it. A note (`WAV0139`) gives the periods and their ticks in the window. A change to X at the very time the dump goes off is dropped with the listing: a real X at that tick has no time, and it is the one change in the file that cannot be told from the listing.

The annex defines TC as the number of 0 to 1 plus 1 to 0 transitions [@ieee1801-2018, p. 523] and says nothing about X or Z. It defines IG as the number of inertial glitch edges, the transitions that an inertial delay algorithm cancels [@ieee1801-2018, p. 524], which a trace of values cannot show. So the toggle across X or Z is a definition of this crate, chosen so that power from TC counts a real toggle that went through X once. The excursion is kept apart in a field of its own and is not reported as IG: the two are different things, and SAIF has no field for the excursion. For a 2-state trace (a simulator that has no X) the fields are exact: no X, no excursion.

## The reader

- **Words.** The file is read through a buffered reader in windows of at most 1 MiB that end after white space, so every word in a window is whole. There is no memory map: a file that is cut while it is read gives an I/O error. A word longer than the window is `WAV0141`.
- **Header.** One pass over the words up to `$enddefinitions $end` builds the scopes, the variables, the time scale and a table from the bytes of an identifier code to the index of a signal. The table is built from the `$var` commands as they are read, so it grows with the header and never with a number of the file. Two variables with one code are aliases of one signal. A size is a limit error above 2^20 bits and a file with more than 2^28 bits is one too (`WAV0141`), so a few bytes cannot ask for gigabytes. Scopes nest to 256.
- **Body.** A word that starts with `#` is a time stamp (unsigned decimal, 64 bits). A word that starts with `b`, `B`, `r`, `R`, `s` or `S` is a value and the next word is its identifier code, whatever the code looks like, so the code `#3` of a vector is no time stamp. A word that starts with `0`, `1`, `x`, `X`, `z` or `Z` is a scalar value and its code. A value shorter than the variable is extended on the left as clause 18 says. Values before the first time stamp are at time 0. A code that no `$var` declares is counted and named, not read (`WAV0138`).
- **Errors.** Faults that leave the stream readable are collected, at most 16, with the byte offset of each; the 17th stops the read (`WAV0144`). Any error makes the result an error. Time stamps that go back are an error (`WAV0137`); equal stamps are fine.
- **Construct inventory.** Every construct of clause 18 is classified as supported, ignored with a note or error in `data/vcd-inventory.tsv` and the table `CONSTRUCTS`; `cargo xtask coverage` checks both against each other and `tests/it/constructs.rs` has a file for every row. The repo does not hold the text of the standard, so the clause numbers are from its published structure, are not checked against the text and have no pages. Forms that SystemVerilog dumps use (`logic`, `int`, `string` and other type words, `struct` and other scope types) are `extra` rows read with a note (`WAV0131`). Extended VCD is `WAV0140`.

## The FST reader

An FST file is a chain of blocks. Opening reads each block header with its length and seeks to the next, so a block that ends after the end of the file is an error at once (a cut file); it reads the header block, the geometry (the length of every signal), the blackouts and the position and times of the data sections, and then decodes the hierarchy. It reads no values and no time table. The result is shared by all passes (`FstMeta`); each pass opens its own handle on the file.

- **Names and kinds.** The hierarchy gives scopes and variables with the index of their signal; a variable that aliases another has the index of that signal. A variable of bits must have the length that the geometry gives its signal. Variables are limited as in the VCD reader: 2^20 bits for one, 2^28 in all, 256 nested scopes (`WAV0148`). Attributes (source locations, comments, enum tables, VHDL types) are consumed and counted in a note (`WAV0149`).
- **Values.** A pass takes the signals of its chunk. For each data section it reads the time table of that section (never the whole file's), the table of where each signal's data is, and the packed data of the selected signals only, and delivers the changes in time order. The first section also has the values at its start time. Characters other than `0 1 x z` are the other states of nine state logic: `h u w l - ?` count as X with a note (`WAV0111`); any other character is `WAV0104`.
- **Dump off.** The blackouts of the file are the dump events of the pass: a dump on comes before the changes of its time, a dump off after them.
- **Errors.** A cut file or a block that is not valid is `WAV0103` (blocks that describe the file) or `WAV0104` (values); a failure of the system is `WAV0146`; a gzip wrapper or a gzip header with flags is `WAV0147`; a size over a limit, or a count the bytes cannot hold, is `WAV0148`. A file without geometry or hierarchy, which an interrupted writer leaves, is `WAV0103` and names the side file `.fst.hier`, which is not read: the reader does not use a file that the caller did not name.
- **Time scale.** The exponent of the header is resolved to the unit and the factor of the VCD forms (1, 10 or 100 of s, ms, us, ns, ps, fs, as or zs); another exponent is `WAV0107` or `WAV0130` and the times stay in ticks.
- **Checks in the copy.** Every length that the file states is checked against the bytes that are there before anything is allocated for it: a block is read as it arrives, a zlib block is decompressed with a limit, an LZ4 block may state at most 255 times its size, the count of signals, of time steps and of blackouts must fit the bytes that carry them, and the tables of a pass are sized by the geometry and by the selected signals. Nothing panics: the arithmetic and the indices on file content are checked, and the library prints nothing. `third-party/fst-reader/UPSTREAM.md` lists each change.

## Parallel read and memory

A VCD body is cut into byte ranges. A range starts at a line that starts a time stamp (`#` and digits alone), found by a search from the target size, and ends where the next one starts. Each range is one scan with its own reader and one state per selected bit. The state of a bit that starts a range has no value before the range, so it keeps what the join needs: its first change and the first known value that came after X or Z. The join applies the first change of a range to the state of the ranges before it and adds the rest, in file order. The result is the one of a single read for any cut; a test cuts the files at every word and a generated file at several sizes and thread counts, and the fuzz entry compares a read with cut reads.

A cut is a guess: the word at the start of a range is taken for a time stamp. It is checked at the end of the range before it. If a range has an error, ends inside a command or after a value that waits for its code, or starts with a time stamp below the stamps before it, the whole body is read again by one range, and the result and the errors are those of a serial read. So the errors and the notes are identical at any thread count. A comment or a value code on a line of its own that starts with `#` is the case of the guess that fails; the cost is one more read of a file that is rare.

The target size of a range is the body divided by four times the threads, at least 1 MiB and at most 64 MiB. At most `threads` ranges run at once, in waves; the joins of a wave run over chunks of bits in parallel. The peak is `(threads + 1)` states of 88 bytes per selected bit (one per running range and the one that joins), 64 bytes per bit for the result, 4 bytes per declared code for the slots, the table of the codes and the names, and a window of 1 MiB per thread. It does not grow with the trace. A thread count of 1 is one range and no join. The parts that are serial are the header (one pass over the declarations, in proportion to the header), the scan of the end of the file on opening (the last 1 MiB, then the last 16 MiB, for the last time stamp) and the search for the starts of the ranges (a few bytes each); the scans and the joins are parallel.

An FST is read in chunks of bits, one pass per chunk, in parallel. The chunks are cut by bit count into about one per thread (at least 4096 bits each, at most 2^20). A pass holds one state of 88 bytes per bit of its chunk, a bit set of the signals of the file (1 bit per signal), the table of the data of the signals of a section (12 bytes per signal of the file), the packed values of its selected signals for one section, and 4 bytes plus 8 bytes per time step of that section (the chain heads and the time table). The peak per thread is `88 x bits of the chunk + 12 x signals of the file + (12 x time steps of one section + the data of the chunk's signals in it)`; the size of a section is the choice of the writer. The time table is per section, so a file with very many time steps no longer costs 8 bytes per step in every pass, and the whole time table is never read.

The activity code runs on the pool of the caller: the global pool, or the pool that the call runs in (`ThreadPool::install`). It builds no pool of its own.

## Sampling

For the replay, a call samples the bits of a list of variables at the edges of a clock. The clock rules: an edge is a 0 to 1 or 1 to 0 change inside `[begin, end]`; edges at one time are one cycle; a change to or from X or Z is no edge (`WAV0120`); a change from no value is no edge, because the level before it is not known. The first value of the clock at time 0 is its initial level. A first value at a later time, or the first value after a dump off, that goes to the level of the chosen edge (1 for rising, 0 for falling, either for both) is counted and reported (`WAV0150`), so a missed first cycle is never silent.

```mermaid
flowchart LR
  v["Selected variables"] --> k["Chunks of whole variables, by bits"]
  k --> a["Pass 1: chunk 1 + clock"]
  k --> b["Pass 2: chunk 2 + clock"]
  k --> c["Pass n: chunk n + clock"]
  a --> o["Blocks of 64 x W cycles: value plane, unknown plane"]
  b --> o
  c --> o
```

Every chunk is one pass over the file for its signals and the clock, so every chunk finds the same cycles. A bit holds its value as a run: a change of the bit ends the run of its old value, which is written into the words of the block with masks (a run of `n` cycles costs the words it covers, not `n` single bits), and the work is per change and per word, not per cycle and bit. A run ends at the number of cycles whose edge is at or before the time of the change. A change that came before the edge in the file at the same time is patched when the edge is seen, from a list of the changes of that time, so the order of lines inside a time step does not matter. A block is flushed when it holds `64 x W` cycles: the open run of every bit is written to its end, a cost per block and bit. A dump off ends every run and leaves the bits without a value (unknown) until the dump is on.

A VCD is parsed once per chunk: the parse is serial and the chunks run side by side, so the total work is the parse times the chunks, and the wall time cannot be less than one parse. A chunk of a VCD therefore has at least 16384 bits (2^14); the chunk count is the bits over the threads, at most 1 chunk per 16384 bits, and a selection of fewer bits is one pass. `chunk_bits` in the options fixes the chunk, which cuts a small file for tests. An FST pass loads only the data of its signals, so its chunks have at least 64 bits and the load is divided with the work. A chunk holds 13 bytes of state per bit, 8 bytes per bit that find the output bits of an alias, and `16 x W` bytes of planes per bit (`bits x (21 + 16 W)`), at most 2^16 bits; the call holds at most one chunk per thread at once, plus the data of the signals of the pass.

The blocks are handed to the callback from the threads of the pool, so the callback is `Fn` and `Sync`; a block is named by `first_cycle` and `first_bit`, the blocks of one chunk come in cycle order, and the order between chunks differs from run to run. The blocks themselves do not: a test compares the planes at 1, 3 and 8 threads, with 1 and 2 words, three edge kinds and two begins against a model that follows the definitions one cycle and one bit at a time, on traces with glitches, X, Z, shuffled lines inside a time step and dump offs.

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

**Why a copy of `fst-reader` for FST, and not the library or the upstream crate.** A review of the FST path on `wellen` 0.25.7 and `fst-reader` 0.17.1 read the code of both and found:

- every pass opened the file with the time table of the whole file (8 bytes per time step) and copied it again to read the end time; per section the arrays of a pass were sized by all signals of the file;
- the signal count, the time step count, the uncompressed lengths and the signal lengths of the file sized allocations (`Vec::with_capacity(max_handle)`, `vec![0; max_handle]` three times per section, `vec![0; uncompressed_length]` for LZ4), and a failed allocation aborts the process, so no guard can catch it;
- `assert!`, `assert_eq!`, `todo!` and `unwrap` on file content in the header, the blackout block, the hierarchy attributes, FastLZ and the chain tables, and unchecked indices and subtractions in the value chains;
- standard output prints for a VHDL variable type, which corrupt the JSON of `--print-output` and the terminal UI;
- a file without geometry silently read the side file `<file>.fst.hier`;
- adjacent split bits are merged into one derived vector.

The decoding itself (the blocks, the varints, the chains, the three packings, the frame) is sound and is what the tests of the upstream crate check against the C library. So the copy keeps the decoding and rewrites the read path around it: the checks above, the sharing of the header between passes, chains sized by the selected signals, and the blackouts. A guard that catches the panics of a library is not enough: it cannot catch the allocations, it prints the panic to standard error, and it reports a fault with no message of its own. No other maintained Rust reader of FST was found; the licence of the copy (BSD-3-Clause) passes `cargo deny`.

**Tests**, `crates/sc-wave/tests/it/`:

- `activity.rs`, `semantics.rs`: hand-written files with counts worked out from the definitions: buses with X and Z, toggles and excursions across X and Z, a toggle that began before the window, changes at the begin and at the end of the window, a window end when the end of the file is unknown, `$dumpoff`, codes like time stamps, split bits, values before the first stamp, type words of later standards, time scale faults.
- `generated.rs`: a generated file of 9000 bits whose codes include `#0` to `#9` on vectors, read at 1, 2, 3 and 8 threads and five range sizes in four windows, against an oracle that shares no code with the reader.
- `constructs.rs`: one file for each of the 120 rows of the inventory, and a check that rows and cases agree.
- `malformed.rs`: every error code of the reader with the place in its message, the limits, the error list, ranges that split a stamp that goes back.
- `fuzz.rs`: 600 mutated VCD seeds and 1500 mutated FST seeds with a fixed generator in CI (a run of 40000 rounds of the VCD found a stamp that goes back between two ranges of one wave, which has a test now; 300000 rounds of the FST found nothing); `cargo xtask fuzz vcd` and `cargo xtask fuzz fst` explore.
- `fst_malformed.rs`: FST files built by hand (a header, a geometry and an LZ4 hierarchy block) with a geometry that states more signals than it holds, an LZ4 block that states 2^40 bytes, variables over the limits, a hierarchy that does not match the geometry and a gzip wrapper; `sim.fst` with a time table that states 2^40 steps, with every byte of a data block set to five values in turn, cut at every length and flipped at every byte. Each gives its code and message or reads, and the binary does not abort.
- `vcd_fst.rs`: two simulations of small testbenches by Icarus Verilog as VCD and as FST (the second with a `$dumpoff` from 30 ns to 60 ns) give the same hierarchy, the same numbers (every field, excursions and unset time included) for seven windows at 1 and 4 threads and the same sampled cycles and clock reports.
- `sample.rs`: the planes of 4 random traces (200 bits and a clock, 700 steps, glitches, X, Z, shuffled lines in a time step, dump offs) against a model that follows the definitions per cycle and bit, at 1, 3 and 8 threads, 1 and 2 words, three edge kinds and two begins; the chunks and their first bits; the clock that starts late; the dump off; the limit of 2^32 bits.
- Each of these was checked with a mutation that must fail it: the window end, the code taken as a time stamp, the undeclared count, the stamp check across ranges of one wave, the first known value after X at the join, the excursion count, the rule at the begin, the check at the end of a range, the error limit, the width limit, `escaped`, the cut value, `$dumpoff` (the values of the command, and the unset time), the change to X at a blackout, the order of a blackout and a change of one time, the signal count of the geometry, the step count of the time table, the LZ4 ratio, the run that ends at a change, the patch of a change before its edge, the flush of the open runs, the first value of the clock and the chunk size.

**Measurements**, from the ignored tests of `tests/it/measure.rs` in a release build, on a host of 28 cores shared with other jobs (the load average was 63 to 95, so the times are upper bounds). Peak memory is read from the kernel every 5 ms.

A generated VCD of 100,000 variables (170,000 bits, one in ten a byte) and 5,000 time steps, a change of 10 percent of the variables per step: 50.1 million changes in 280 MiB. Three runs of each, back to back.

| Read | Threads | Wall (s) | CPU (s) | Peak anonymous (MiB) |
|---|---|---|---|---|
| Own reader | 1 | 2.9, 3.0, 4.8 | 2.9, 3.0, 4.9 | 29 to 38 |
| Own reader | 8 | 1.1, 1.1, 1.9 | 7.4, 7.5, 12.3 | 158 to 162 |

At 8 threads the parallel efficiency (CPU time over wall time times threads) is 0.82 to 0.85 and the share of the wall time with exactly one thread running is 0.05 to 0.07. The speed-up over one thread is 2.6 to 2.8. The CPU time at 8 threads is 2.5 times that at one thread although the work is one parse in both; the algorithm does not explain it and it was not isolated, the host being oversubscribed. The peak at 8 threads is `(8 + 1) x 88 x 170,000 = 135 MiB` of states plus 11 MiB of results, as stated above. The memory is in proportion to the selected bits and the threads, not to the file.

For reference, a reader built on the library read the same file in 5.2 to 6.8 s at one thread (42 MiB) and 2.1 to 2.4 s at 8 threads (157 MiB), with every pass parsing the whole file (efficiency 0.64 to 0.85). Those runs were made at a load average of 20 to 60 and not back to back with these, so the comparison is indicative. The own reader parses the file once in total at any thread count.

**FST and sampling.** The inputs are a generated VCD for sampling (`SC_WAVE_FLOPS`, `SC_WAVE_CYCLES`: 2000 flops, 100,000 clock cycles, each flop changing with probability 0.2 at an edge: 40.0 million changes in 152 MiB) and one simulation of a generated testbench by Icarus Verilog 13.0 (2000 flops that change when two taps of a 32 bit shift register are 1, 100,000 clock cycles, 4003 variables and 24,499 bits) written as a VCD (95 MiB) and as an FST (0.5 MiB). Both files give the same numbers for every bit (the test asserts it). The runs are in a release build, back to back, at a load average of 8 to 15.

| Read | Threads | Wall (s) | CPU (s) | Peak anonymous (MiB) |
|---|---|---|---|---|
| Activity of the VCD, all 24,499 bits | 1 | 0.46, 0.59 | 0.46, 0.59 | 5 |
| Activity of the VCD | 8 | 0.12 | 0.67 | 29 |
| Activity of the FST | 1 | 0.88, 1.03 | 0.88, 1.04 | 33 |
| Activity of the FST | 8 | 0.20 | 0.84 | 60 |
| Sampling of 2000 flops, generated VCD, 4 words | 1 | 0.96, 0.96, 0.96 | 0.96 to 0.98 | 2 |
| Sampling of 2000 flops, generated VCD | 8 | 0.96, 0.96, 0.97 | 0.96 to 0.98 | 2 |
| Sampling of 2000 flops, Icarus VCD | 1 and 8 | 0.62 to 0.66 | 0.62 to 0.66 | 3 |
| Sampling of 2000 flops, Icarus FST | 1 | 0.82, 0.85, 1.42 | 0.82, 0.85, 1.40 | 27 |
| Sampling of 2000 flops, Icarus FST | 8 | 0.14, 0.16, 0.18 | 0.97 to 1.25 | 48 |
| Sampling of 100,000 flops over 2000 cycles, generated VCD (190 MiB, 40 million changes) | 1 | 2.30, 2.31 | 2.32, 2.33 | 22 |
| Sampling of 100,000 flops over 2000 cycles, generated VCD | 8 | 1.28, 1.33 | 7.10, 7.55 | 35 |

What the numbers say:

- Sampling a VCD of 2000 bits is bound by the parse, which is serial, so it takes one parse at any thread count; it is one chunk (below 16384 bits a chunk would only repeat the parse). Chunks of 64 bits (the least of an FST) on the same file took 1.04 to 1.09 s of wall time and 7.7 to 8.4 s of CPU at 8 threads against 1.0 to 1.5 s and 1.0 to 1.5 s at one thread: 8 parses for no gain. That is why the chunks of a VCD have at least 16384 bits.
- The same 40 million changes cost 0.96 s at 2000 bits and 2.3 s at 100,000 bits, so the cost that grows with the bits is in the state and the fill, which the chunks divide. The 7 chunks (six of 16384 bits and one of 1696) give a speed-up of 1.7 to 1.8 at 3.1 to 3.2 times the CPU (efficiency 0.69 to 0.71, the share of the wall time with one thread running 0.02 to 0.23). The rest is the parse per chunk that the design states.
- Sampling an FST divides the load: 5.1 to 7.9 times faster at 8 threads (the three pairs of runs in order: 1.42 and 0.18 s, 0.85 and 0.14 s, 0.82 and 0.16 s) for about the CPU of one thread (efficiency 0.84 to 0.86, one thread busy 0.03 of the time). One thread takes 0.82 to 1.42 s against 0.62 s for the VCD of the same simulation: the FST is 190 times smaller to read and costs more to decode.
- The activity of an FST at 8 threads has an efficiency of 0.52 and one thread busy 0.35 of the time: the header of the file (the geometry and the hierarchy of 4003 variables) is read before the passes and the 24,499 bits are 6 chunks of at least 4096 bits. The file is small; the numbers are for the shape, not for a file of many gigabytes.
- The bound `bits x (21 + 16 W)` is 8.5 MB for 100,000 bits and 4 words; the peak anonymous memory of the sampling is 22 MiB at one thread and 35 MiB at 8, which also hold the header of 100,000 variables and, at 8 threads, a window of 1 MiB and the scratch of every chunk.

The trace of the Ibex benchmark is not measured here. The numbers of this page are for the generated files and the Icarus simulation.

## Revisit when

A VCD whose lines that start with `#` are often not time stamps makes the guess of the ranges fail often: cut by a scan for the commands instead. An upstream release of `fst-reader` has no panic or allocation by a file number on its read path and has the blackouts and the per-signal chains: drop the copy. A sampling of many more bits than one chunk of a VCD, or an activity of a trace of many gigabytes, needs one parse for all chunks (a parse that hands its changes to the chunks) or the join across files: keep the states per range and join later. A file in a gzip wrapper, or one that needs the side file of an interrupted writer, is asked for by a user: read the wrapper in blocks, not into memory.
