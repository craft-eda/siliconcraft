---
title: SAIF reader
---

## Decision

`sc-saif` is our own reader of the Switching Activity Interchange Format. It depends on `craft-api` only, so a caller converts the model to its own data. The grammar is Annex I of IEEE Std 1801-2018 [@ieee1801-2018, Annex I]: the backward file, the library forward file and the RTL forward file. The reference page is [SAIF](/formats/saif/).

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
- The port declaration of I.4.8 is `(PORT port_name {port_directive})` in the grammar and a list of named ports in the example. Both are read, and the example form is counted in a note (`SAF0130`).
- The `TIMESCALE` of the annex is two tokens (`1 ps`); one word (`1ps`) is split and noted (`SAF0122`).

Every other form that the reader accepts and the grammar does not have also gets a counted note with its own code, and a row in the construct table: header items in another order, specifications after a nested instance (backward or RTL), a virtual instance without exactly one `PORT`, a construct without an entry, a name that is no identifier, and a forward file without the `lib` marker. The list is on the [SAIF](/formats/saif/) page. A reader that accepts a form silently would hide a fault of the generator that wrote the file; a note with a count shows it and costs nothing when the file is in the grammar.

The second string of `SAIFVERSION` is optional in the annex (I.4.3.1). A forward file without it is read by its first construct, so a library forward file is not rejected for a marker that the annex does not require.

### Names

The file spells a name with escapes and a divider. The reader keeps the spelling and the matching is left to the caller, which needs to say which rule matched. `walk_entries` gives each entry in two forms, the file form and a normalised form, and `bus_bit` gives the bus bit with the way the file wrote it. Plain and escaped brackets have one normalised name but are told apart, so a caller can count each rule.

### Cost

The reader is one serial pass over the text that builds the model. The serial part is the whole read, and it grows with the file, so the page states why it is allowed.

- The text is one ordered stream. What a byte means depends on all bytes before it: whether it is inside a string, a comment or an escape, and how deep the parentheses are. A split at instance boundaries needs the depth of every byte, so it needs a pass over the text with the same rules as the lexer first.
- The measured cost is small (the table below), and nothing in the pass grows with the design beyond the entries it keeps.
- A caller that needs the model in parallel walks it by instance after the read (`walk_entries` is a sequential walk; the instances are independent subtrees).

The measurement is the ignored tests `measure_large_backward_file` and `measure_flat_backward_file` of the crate. They generate a backward file with 2 000 000 nets and read it. Each net has `T0`, `T1`, `TX`, `TC` and `IG` and a name such as `n\[12\]_345`. The large file has 1000 nets per instance in 2000 instances under one top; the flat file has all nets in one instance. They ran in a release build on one machine (Intel Core i7-14700, 20 cores and 28 threads, 62 GB), one process per test, back to back, twice each; the read is one thread. The box has 28 threads. The load average was 30 to 33 during the runs (other jobs on other cores), so the times are not those of an idle box and the two runs of a file differ by up to 40 percent; the memory columns do not depend on the load and agree between the runs.

| File | Text | Read, run 1 and run 2 | Per net | Peak RSS | Model resident | Model at the peak |
|---|---|---|---|---|---|---|
| 1000 nets per instance | 117 MB | 1.16 s and 1.58 s | 579 and 792 ns | 368 MB | 125 bytes per net | 125 bytes per net |
| all nets in one instance | 124 MB | 2.04 s and 1.69 s | 1018 and 847 ns | 405 MB | 125 bytes per net | 140 bytes per net |

The peak includes the text, which the generator and the reader share in the test. A walk of all entries (`walk_entries`) takes 0.06 to 0.13 s and `stats` 0.01 to 0.04 s on the same model, 29 to 66 ns and 7 to 22 ns per net.

The cost is 579 to 1018 ns per net, which is 102 to 61 MB/s of text; a design of 10 million nets reads in about 6 to 10 s on one thread on this loaded box. That is the number that the serial pass rests on. The walk over the finished model costs at most a fifteenth of it.

The memory bound is a number per entry. The model costs, for every net, 96 bytes (`size_of::<Net>()`, pinned by a unit test) plus its name as one allocation, and for every port 144 bytes plus its name. The measured model is 125 bytes per net, so a name of at most 24 bytes with its allocation costs 29 bytes. Each list of an instance (nets, ports, leakage, children), of an RTL declaration and of a library is shrunk to its length at the end of its construct, so the bound holds after the read and no list keeps the spare capacity of its last doubling (a unit test reads lists of 1025 entries and checks it). The shorter lists inside an entry, such as the items of a `COND` or the operands of a chain, keep up to twice their length.

The flat file has a peak of 140 bytes per net against 125 resident. The 15 bytes are the duplicate-name index of the one instance that holds all 2 million nets: a vector of 16 bytes per entry (32 MB for 2 million nets, 16 bytes per net), freed at the end of the instance. The doubling of the list cannot account for them: at its last growth the old buffer and its copy hold 201 MB (2 x 1 048 576 x 96 bytes) against 192 MB of nets at the end, which is 4.5 bytes per net. A flat top level of a netlist is still the worst case, because the index is the size of its largest instance.

The instance depth is limited to 256 and the parentheses and `!` of a conditional expression to 128, which bounds the stack. A chain of one operator is one node with all its operands, so a condition with a million operators costs no stack, in the parse or in the drop (a test reads a million operators of each kind on the small stack of a test thread). A repeated-name check sorts an index of the names of one instance at the end of the instance, so its extra memory is bounded by the largest instance (16 bytes per entry, the 15 bytes of the flat peak above).

### What would change it

- A maintained Rust crate that reads all three kinds of file, passes `cargo deny` and gives error positions.
- A measured read time that is more than a small share of the time of a power report on a design of millions of nets: the conversion of entries would then go in parallel by instance, and the pass would find the instance boundaries first.
