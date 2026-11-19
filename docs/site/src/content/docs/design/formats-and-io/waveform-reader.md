---
title: Waveform reader
description: How the tool reads a VCD or FST file for activity and for the sampling of a replay, what it counts, and the cost in time and memory.
---

## Decision

The crate `sc-wave` reads a VCD [@ieee1364-2005, clause 18] or FST file in passes over a list of signals. It never holds the whole trace in memory. The format code is the library `wellen` [@wellen], used through its streaming interface only. The crate has no database; the command that stores the result in the design is a later step.

```mermaid
flowchart LR
  f["VCD or FST file"] --> h["Header: scopes, variables, time scale"]
  h --> sel["Selection of variables"]
  sel --> c1["Pass 1: chunk of bits"]
  sel --> c2["Pass 2: chunk of bits"]
  sel --> cn["Pass n: chunk of bits"]
  f --> c1
  f --> c2
  f --> cn
  c1 --> j["Join in chunk order"]
  c2 --> j
  cn --> j
  j --> out["Time at 0, 1, X, Z and transitions per bit"]
  f --> s["Sampling pass at clock edges"]
  sel --> s
  s --> blocks["Blocks of 64 x W cycles as words per bit"]
```

What it gives:

- **Names.** Every variable keeps the name the file spells. Every bit has the file form (`top.u.bus[3]`, scopes joined with `.`) and a normalised form (`top/u/bus[3]`, the leading `\` of an escaped identifier removed, a `/` or `\` inside a name written `\/` or `\\`), and the name of its bus without the bit. `Wave::walk_bits` hands out both forms from reused buffers, so a matcher does not allocate per bit. A vector without a range of its width is numbered from 0 at its least significant bit, with a note (`WAV0112`).
- **Activity.** For a window `[begin, end]` in ticks of the file (the whole file by default), each bit has the ticks at 0, 1, X and Z, the ticks before its first value, the transitions between 0 and 1 and the changes with X or Z at either end. A change at a time in `(begin, end]` counts. The value at `begin` is the last value given at or before it. A value dumped again is no transition. Several changes of a bit at one time all count, so a glitch inside a time step is a transition. The five times add up to the window for every bit.
- **Time scale.** The unit of the file is resolved to a factor and a power of ten of seconds. A file without a usable one is `WAV0106` or `WAV0107` and the times stay in ticks; no unit is assumed.
- **Sampling.** For a clock of one bit, an edge (rising, falling or both) and a list of variables, the value of each bit immediately before each edge, in blocks of `64 x W` cycles as `W` words per bit, a value plane and an unknown plane (X, Z or no value). A change at the time of the edge is not in the sample, which is what a flop captures. This is for the replay of an RTL trace.

Nothing is skipped without a code. A variable that is real, a string or an event has no value of 0, 1, X or Z and is not counted: `WAV0108`, `WAV0109` and `WAV0110` name how many and the first. A value outside 0, 1, X and Z (the other states of a nine state signal) counts as X with `WAV0111`. A window that ends after the file is cut with `WAV0114`; a window that begins at or after the end is `WAV0115`; bits that have no value for the first part of the window are `WAV0116`. A cut file is `WAV0103` (header), `WAV0104` (values) or `WAV0124` (the last value has no identifier). Time stamps that go back are `WAV0125`.

## Parallel passes and memory

The values of a VCD are text that one reader parses in order. A pass is one parse of the file for the signals of one chunk. The bits are cut into chunks and the chunks run in parallel on a pool of `threads` threads, each with its own reader and copy of the header. Each bit is accumulated alone, so the result does not depend on the cut, and the chunks are joined in order: the output is the same at any thread count (a test compares 1, 2, 3 and 8 threads with an oracle that counts tick by tick). The scan of the time stamps is one more task next to the chunks.

The number of chunks is the number of threads, but a chunk is at least 4096 bits (a small file is one pass) and at most 2^20 bits. A running pass holds one accumulator of 72 bytes per bit of its chunk, a table of 4 bytes per signal of the file up to the highest it needs, its copy of the header, and the value being delivered. The accumulators of a finished chunk stay until the join. The peak is `threads` times (header plus table), plus at most 184 bytes per selected bit at the join (the accumulators, the joined bits and the result of the variables, 56 bytes per bit). That part is in proportion to the answer, not to the trace. The file is mapped by the library and its pages are in the page cache, not in the memory of the process; they count in the resident size of each mapping.

The sampling pass is serial: its cycles are in order. A caller with many signals splits them over several calls on its own threads; each call takes the same clock and gives the same cycles. A call keeps 10 bytes per bit of the pass, 4 bytes per sampled bit and a block of `2 x bits x W` words.

## The crate question

`wellen` 0.25.7 (13 October 2026, BSD-3-Clause, the library of the Surfer viewer) reads VCD, FST and GHW. Its licence and those of its dependencies pass cargo-deny. It has two ways to read the body of a file:

- **Whole body.** `simple::read` parses the body once, with several threads for a VCD, and keeps all changes of all signals in memory, compressed. For FST it keeps only the time table and loads signals one by one from the file.
- **Streaming.** `stream` parses the body and calls back for each change of the signals of a filter. It holds nothing but the value being delivered. For FST the filter is passed to the block reader.

The whole-body mode is the fastest, but a VCD costs memory in proportion to the trace (measured below), so it fails the rule that the whole trace is never in memory. The crate uses the streaming mode. A VCD stream is serial inside a pass, so the parallelism is across passes, and each pass pays the full parse; that limits the speed-up (measured below).

Alternatives that were looked at: the `vcd` crate (MIT) reads and writes VCD one command at a time and has no FST. `fst-reader` (BSD-3-Clause), which `wellen` uses for FST, reads FST only. With either we would write the glue that `wellen` has: one hierarchy and one value interface over both formats.

Limits of the library that the crate guards or reports:

- It has `assert!` and `unwrap` on file content. Every call goes through a guard that turns a panic into `WAV0105`, so a file never takes the process down. The panic message is still printed to standard error by the process hook.
- It drops the changes under a time stamp that goes back and prints a warning to standard output. The crate scans the stamps itself and reports `WAV0125`.
- It drops a value change for an identifier that no `$var` declares, without any report. The crate cannot see these values. This is the one place where the rule that nothing is skipped silently is not met; it needs either a change in the library or a reader of our own for the body.
- It maps the file with `unsafe` code; a file that is shortened while it is read can end the process. Files must not change during a read.

## Evidence

Tests: `crates/sc-wave/tests/it/`. Hand-written files with counts worked out from the definitions above (`activity.rs`, `names.rs`): bits, buses with X and Z, a window at the changes and a window between them, a window that ends after the file or begins after it, aliases, escaped names and a name with `/`, ranges that go up and down, time scales, no time scale, bits without a first value, nine state values, repeated values and glitches. `vcd_fst.rs`: one simulation of a small testbench by Icarus Verilog written as VCD and as FST gives the same hierarchy, the same numbers for five windows at 1 and 4 threads, and the same sampled cycles; the numbers of the clock and of one signal are the ones of the testbench. `generated.rs`: a generated file of 9000 bits, read at 1, 2, 3 and 8 threads in four windows, against an oracle that shares no code with the reader. `sample.rs`: edges, windows, X on the clock, and a counter sampled in blocks of 64, 128 and 192 cycles with the counter changing before or after the clock in the file. `malformed.rs`: missing file, directory, other formats, cut headers, bad values, a vector of the wrong width (a panic of the library), a cut last value and time stamps that go back, each with its code.

Measurements, from the ignored tests of `tests/it/measure.rs` in a release build, on a host of 28 cores shared with other jobs (the load average was between 20 and 60). Peak memory is read from the kernel every 5 ms and split in anonymous memory (the heap) and file pages. Each pass maps the file again, and each mapping counts its resident pages although they are the same pages of the page cache, so the file pages grow with the passes and are not memory of the process.

A generated VCD of 100,000 variables (170,000 bits, one in ten a byte) and 5,000 time steps, a change of 10 percent of the variables per step: 50.1 million changes in 280 MiB. Three runs of each; the range is given.

| Read | Threads | Wall (s) | CPU (s) | Peak anonymous (MiB) | Peak file pages (MiB) |
|---|---|---|---|---|---|
| Streaming (this crate) | 1 | 5.2 to 6.8 | 5.2 to 6.7 | 42 | 284 |
| Streaming (this crate) | 8 | 2.1 to 2.4 | 12.5 to 14.5 | 157 | 1580 to 1840 |
| Whole body (`simple::read`) | its own pool | 0.98 | 11.1 to 11.3 | 330 | 283 |

At 8 threads the parallel efficiency (CPU time over wall time times threads) is 0.64 to 0.85 and the share of the wall time with exactly one thread running is 0.09 to 0.25. The speed-up over one thread is 2.2 to 2.5, not 8: every pass parses the whole file, so the wall time cannot fall under one parse, and the CPU time grows with the number of passes. The whole-body mode parses the file in byte ranges and is faster, but it keeps 330 MiB of heap for a 280 MiB file, about 1.2 bytes per byte of file: it grows with the trace. The streaming mode keeps 42 MiB at one thread, in proportion to the selected bits (the result of 56 bytes per bit and the accumulators of 72 bytes per bit are 21 MiB for 170,000 bits), and 157 MiB at 8 threads, a copy of the header and the tables for each pass.

A simulation of 5,000 small instances (45,049 bits, 2,000 clock cycles) by Verilator written as VCD (144 MiB) and as FST (0.4 MiB) gives the same numbers for every bit from both files (the test fails otherwise). VCD takes 1.85 s at 1 thread (8 MiB heap) and 1.30 s at 8 threads (26 MiB); FST takes 1.44 s (35 MiB) and 0.24 s (67 MiB). The FST is small and compressed, so a pass over it costs less than a parse of the VCD.

The trace of the Ibex benchmark is not measured here: the step that dumps it is a later change. The numbers of this page are for the generated file and the Verilator simulation.

## Revisit when

A trace is too large for the parse of every pass: read the body of a VCD in byte ranges by a reader of our own (the header and the names stay as they are), which also closes the gap of undeclared identifiers. The library gets a streaming interface that splits a VCD by time. The activity of a trace of many gigabytes is needed at the speed of the whole-body mode: split the bits over fewer passes and keep the result in memory.
