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
- The port declaration of I.4.8 is `(PORT port_name {port_directive})` in the grammar and a list of named ports in the example. Both are read, and the example form is counted in a note (`SAF0130`).
- The `TIMESCALE` of the annex is two tokens (`1 ps`); one word (`1ps`) is split and noted (`SAF0122`).

Every other form that the reader accepts and the grammar does not have also gets a counted note with its own code, and a row in the construct table: header items in another order, specifications after a nested instance, a virtual instance without exactly one `PORT`, a construct without an entry, a name that is no identifier, and a forward file without the `lib` marker. The list is on the [SAIF](/formats/saif/) page. A reader that accepts a form silently would hide a fault of the generator that wrote the file; a note with a count shows it and costs nothing when the file is in the grammar.

The second string of `SAIFVERSION` is optional in the annex (I.4.3.1). A forward file without it is read by its first construct, so a library forward file is not rejected for a marker that the annex does not require.

### Names

The file spells a name with escapes and a divider. The reader keeps the spelling and the matching is left to the caller, which needs to say which rule matched. `walk_entries` gives each entry in two forms, the file form and a normalised form, and `bus_bit` gives the bus bit with the way the file wrote it. Plain and escaped brackets have one normalised name but are told apart, so a caller can count each rule.

### Cost

The reader is one serial pass over the text that builds the model. The serial part is the whole read, and it grows with the file, so the page states why it is allowed.

- The text is one ordered stream. What a byte means depends on all bytes before it: whether it is inside a string, a comment or an escape, and how deep the parentheses are. A split at instance boundaries needs the depth of every byte, so it needs a pass over the text with the same rules as the lexer first.
- The measured cost is small (the table below), and nothing in the pass grows with the design beyond the entries it keeps.
- A caller that needs the model in parallel walks it by instance after the read (`walk_entries` is a sequential walk; the instances are independent subtrees).

The measurement is the ignored tests `measure_large_backward_file` and `measure_flat_backward_file` of the crate. They generate a backward file with 2 000 000 nets and read it. Each net has `T0`, `T1`, `TX`, `TC` and `IG` and a name such as `n\[12\]_345`. The large file has 1000 nets per instance in 2000 instances under one top; the flat file has all nets in one instance. They ran in a release build on one machine (Intel Core i7-14700, 20 cores and 28 threads, 62 GB), one process per test, back to back, twice each; the read is one thread. The load average of the box was 9 to 10 during the runs (other jobs on other cores), so the times are not those of an idle box, and the two runs agree within 2 percent.

| File | Text | Read | Speed | Per net | Peak RSS | Model resident |
|---|---|---|---|---|---|---|
| 1000 nets per instance | 117 MB | 1.17 s | 100 MB/s | 585 ns | 373 MB | 127 bytes per net |
| all nets in one instance | 124 MB | 1.41 s | 88 MB/s | 706 ns | 404 MB | 125 bytes per net |

The peak includes the text, which the generator and the reader share in the test. A walk of all entries (`walk_entries`) takes 0.07 s and `stats` 0.01 s on the same model, 35 ns and 5 ns per net.

The cost is 585 to 706 ns per net, which is 100 to 88 MB/s of text; a design of 10 million nets reads in about 6 to 7 s on one thread. That is the number that the serial pass rests on. The walk over the finished model costs about a seventeenth of it.

The memory bound is a number per entry. The model costs, for every net, 96 bytes (`size_of::<Net>()`, pinned by a unit test) plus its name as one allocation, and for every port 144 bytes plus its name. The measured model is 127 bytes per net, so a name of up to 20 bytes with its allocation costs 31 bytes. While a list grows, its old and new buffer exist together, which is at most 3 times its used size; the flat file shows it as 139 to 140 bytes per net at the peak against 125 resident, because all 2 million nets are one list. A flat top level of a netlist is therefore the worst case, and it costs 14 bytes per net more at the peak.

The instance depth is limited to 256 and the parentheses and `!` of a conditional expression to 128, which bounds the stack. A chain of one operator is one node with all its operands, so a condition with a million operators costs no stack, in the parse or in the drop (a test reads a million operators of each kind on the small stack of a test thread). A repeated-name check sorts an index of the names of one instance at the end of the instance, so its extra memory is bounded by the largest instance (16 bytes per entry).

### What would change it

- A maintained Rust crate that reads all three kinds of file, passes `cargo deny` and gives error positions.
- A measured read time that is more than a small share of the time of a power report on a design of millions of nets: the conversion of entries would then go in parallel by instance, and the pass would find the instance boundaries first.
