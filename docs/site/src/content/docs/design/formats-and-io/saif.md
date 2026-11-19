---
title: SAIF reader
---

## Decision

`sc-saif` is our own reader of the Switching Activity Interchange Format. It depends on `sc-api` only, so a caller converts the model to its own data. The grammar is Annex I of IEEE Std 1801-2018 [@ieee1801-2018, Annex I]: the backward file, the library forward file and the RTL forward file. The reference page is [SAIF](/formats/saif/).

### Why an own crate

The crate rule asks for a maintained crate first.

- A search of crates.io for `saif` on 19 November 2026 finds no crate that reads SAIF. The closest, `trace2power`, reads VCD and FST traces.
- `cppSaif` (github.com/wsong83/cppSaif) is a C++ SAIF reader. Its `LICENSE` file is the GNU Lesser General Public License version 3, and it is not a Rust crate.
- The grammar is small: parentheses, strings, numbers, four operators and 40 keywords. A recursive-descent reader of our own is short and gives the position of every error.

### What the reader keeps

Every construct of the annex goes into the model, so the reader has no ignored class. What a user of the model needs, per net: `T0`, `T1`, `TX`, `TZ`, `TB`, `TC`, `TG`, `IG` and `IK`. The state and path forms are kept in full, so a later user can read them without a second pass.

The reader follows the grammar where the annex text disagrees with its own examples:

- The leakage example of I.3.10.4 has unbalanced parentheses. The reader follows the grammar of I.3.6 and I.3.10.4, one group per state-dependent timing construct.
- The port example of I.3.10.3 writes `(IOPATH B) (TC 2)`. The reader reads it and the grammar form `(IOPATH B (TC 2))` and counts the first (`SAF0123`).
- The port declaration of I.4.8 is `(PORT port_name {port_directive})` in the grammar and a list of named ports in the example. Both are read.
- The `TIMESCALE` of the annex is two tokens (`1 ps`); one word (`1ps`) is split and noted (`SAF0122`).

### Names

The file spells a name with escapes and a divider. The reader keeps the spelling and the matching is left to the caller, which needs to say which rule matched. `walk_entries` gives each entry in two forms, the file form and a normalised form, and `bus_bit` gives the bus bit with the way the file wrote it. Plain and escaped brackets have one normalised name but are told apart, so a caller can count each rule.

### Cost

One serial pass over the text builds the model. The text is one stream and the work per entry is a few tens of nanoseconds, so the pass is serial: nothing in it grows with the design beyond the entries it keeps. The memory is the text, which the caller holds, plus the model: a net is its name and a fixed record of the nine simple attributes, with no allocation sized by the file. The instance depth is limited to 256 and a conditional expression to 128, which bounds the stack. A repeated-name check sorts the names of one instance at the end of the instance, so its extra memory is bounded by the largest instance. The ignored test `measure_large_backward_file` in the crate times the read and the peak memory on a generated file.

### What would change it

- A maintained Rust crate that reads all three kinds of file, passes `cargo deny` and gives error positions.
- A measured read time that is more than a small share of the time of a power report on a design of millions of nets: the conversion of entries would then go in parallel by instance, and the pass would find the instance boundaries first.
