---
title: SAIF
description: The SAIF switching activity reader.
---

## Read

`sc_saif::read` reads a SAIF file of any of the three kinds of Annex I of IEEE Std 1801-2018 [@ieee1801-2018, Annex I]: the backward file (the switching activity of a simulation), the library forward file (the state and path directives of the cells) and the RTL forward file (the mapping of RTL names to gate-level names). There is no writer. The reader is in the crate `sc-saif`; the reasons for it are on the [SAIF reader](/design/formats-and-io/saif/) page.

## Kind of file

The kind follows from the header and, for a forward file, from its first construct:

| `SAIFVERSION` | `DIRECTION` | First construct after the header | Kind |
|---|---|---|---|
| one string | `backward` | `INSTANCE` or `VIRTUAL_INSTANCE` | backward |
| two strings, the second `lib` or `LIB` | `forward` | `LIBRARY` | library forward |
| one string | `forward` | `LIBRARY` | library forward, with a note (`SAF0132`) |
| one string | `forward` | `INSTANCE`, or none | RTL forward |

The annex makes the second string of `SAIFVERSION` optional (I.4.3.1), so a forward file without it is read by its content. A second string with `backward`, a second string other than `lib` or `LIB`, and a `DIRECTION` other than `backward` or `forward` are `SAF0112`. A top-level construct that does not fit the kind is `SAF0124`: a `LIBRARY` in a backward file or after an `INSTANCE`, an `INSTANCE` or `VIRTUAL_INSTANCE` in a library forward file, a `VIRTUAL_INSTANCE` in an RTL forward file. A header item after the first construct is `SAF0125`.

## Header

`SAIFVERSION` and `DIRECTION` are required, and `DURATION` in a backward file (`SAF0105`). A backward header has `TIMESCALE` and `DURATION`; a forward header has neither (`SAF0109`), and `Header::timescale` is `None` for it. Syntaxes 2, 24 and 40 fix the order of the items. The reader takes them in any order and counts the items that come early in one note (`SAF0126`). An item twice is `SAF0106`.

- `DIVIDER` is `/` or `.`. An absent or empty value takes the default `.` (`SAF0120`).
- `TIMESCALE` is a factor of 1, 10 or 100 and a unit of `s`, `ms`, `us`, `ns`, `ps` or `fs`. An absent or empty value takes the default 1 ns (`SAF0120`). A factor and unit written as one word (`10ps`) are split, with a note (`SAF0122`). `Timescale::femtoseconds` gives one time value in femtoseconds.
- `DESIGN`, `DATE`, `VENDOR`, `PROGRAM_NAME` and `PROGRAM_VERSION` are strings. The model has `None` for an absent or empty one, and one note names them (`SAF0119`).
- A version other than `2.0` is read by the grammar of 2.0, with a note (`SAF0121`).

## Fields

All values are IEEE double-precision numbers (I.2.4) and are not negative. A time is in units of `TIMESCALE`, so `(TIMESCALE 100 us)` with `(T1 92.5)` is 9250 us (I.3.4).

| Keyword | Where | Meaning | Unit | Annex |
|---|---|---|---|---|
| `DURATION` | header | the total time that the activity covers | time scale | I.3.3.11 |
| `T0` | net, port | total time at value 0 | time scale | I.3.4 |
| `T1` | net, port | total time at value 1 | time scale | I.3.4 |
| `TX` | net, port | total time at an unknown value | time scale | I.3.4 |
| `TZ` | net, port | total time in a floating bus state | time scale | I.3.4 |
| `TB` | net, port | total time in a bus contention state | time scale | I.3.4 |
| `TC` | net, port | number of 0 to 1 plus 1 to 0 transitions | edges in `DURATION` | I.3.5.1 |
| `TG` | net, port | number of transport glitch edges | edges in `DURATION` | I.3.5.1 |
| `IG` | net, port | number of inertial glitch edges | edges in `DURATION` | I.3.5.1 |
| `IK` | net, port | inertial glitch de-rating factor | factor, no unit | I.3.5.4 |
| `T1` | leakage item | total time in any of the states of the condition | time scale | I.3.6 |
| `T0` | leakage item | total time in none of the states of the condition | time scale | I.3.6 |

Glitches are counted by edges, not by pulses (note of I.3.5.3). The toggle rate of an entry is `TC` over `DURATION`, and the share of time at 1 is `T1` over `DURATION`, both in time-scale units. A count above 2^53 is rounded to the nearest double.

## Conditional forms

The state and path forms of a port say which part of the activity belongs to which state of the cell, so a power annotation reads them as follows.

- `COND` items are priority-encoded. An item applies to the states where its condition holds and no earlier condition holds, and `COND_DEFAULT` applies to the states where no condition holds (I.3.6, I.3.7, I.3.9). The model keeps the items in file order, which is the order of priority.
- `RISE` and `FALL` split the toggle count of an item: `RISE` counts the 0 to 1 transitions and `FALL` the 1 to 0 transitions (I.3.7).
- The state of a transition is the cell state immediately before it. For a transition of an output pin it is the state immediately before the input transition that causes it, not the state before the output transition (I.3.7).
- `IOPATH` gives the toggles caused by the listed input pins, and `IOPATH_DEFAULT` those caused by the cell inputs that no `IOPATH` of the construct lists (I.3.8). A state- and path-dependent port puts such a path construct in each `COND` item and is priority-encoded like the state-dependent form (I.3.9).

## Reading of the annex

The annex uses four terms without a rule. The reader reads each as follows.

- `path` (Syntax 22) is the hierarchical name of the instance (I.3.11). The reader takes it as relative to the parent instance and `Saif::walk_entries` joins the paths of the ancestors with the divider. A top instance is its own path.
- `lforward_saif_info` (Syntax 23) is read as `{library_sdpd_info}`, that is, a list of `LIBRARY` constructs (Syntax 38).
- `hierarchical_identifier` (Syntaxes 49 and 50) is read as one word. Its segments are the parts between dividers that no backslash escapes, and each is an identifier (I.2.9).
- `hchar` (Syntaxes 10, 32 and 48) is read as one word: `/` or `.` (`SAF0110` for any other).

A name is kept as the file spells it. I.2.9 says what an identifier is: letters, digits and `_`, no digit first, an optional `[digits]` at the end, and every other character escaped. A name that is none, such as `1a`, `a-b` or a path with an empty segment, is read and counted in one note (`SAF0131`). The `/` and `.` of a path are the divider of the header.

The reader accepts these forms that the grammar does not have, each with one counted note:

| Form | Note |
|---|---|
| header items in another order than Syntaxes 2, 24 and 40 | `SAF0126` |
| `NET`, `PORT` or `LEAKAGE` after a nested instance (Syntax 22 puts them before), and `PORT` or `NET` after a nested RTL declaration (Syntax 50) | `SAF0127` |
| a `VIRTUAL_INSTANCE` with no `PORT` or more than one (Syntax 22 has one) | `SAF0128` |
| a `NET`, `PORT` or `LEAKAGE` with no entry (Syntaxes 19, 20, 21), or a module `PORT` with no name (Syntax 37) | `SAF0129` |
| the port list `(PORT (A ...) (B ...))` of the example of I.4.8 (Syntax 37 is `(PORT A ...)`) | `SAF0130` |
| a path-dependent item written `(IOPATH B) (TC 2)` as in the example of I.3.10.3 (Syntax 18 is `(IOPATH B (TC 2))`) | `SAF0123` |
| `TIMESCALE` factor and unit in one word, `1ps` | `SAF0122` |
| a name that is not an identifier of I.2.9 | `SAF0131` |
| a forward file without the `lib` marker whose first construct is a `LIBRARY` | `SAF0132` |

The leakage example of I.3.10.4 has unbalanced parentheses. The reader follows Syntax 15 and Syntax 21, one group per state-dependent timing construct, and rejects the example text with `SAF0109` at its bare `COND`.

## Model

A backward file is a tree of instances. Each instance has its nets, ports, leakage specifications and child instances, in file order. The nets of all `NET` constructs of an instance are one list, and so are its ports.

- A net or port has the simple attributes `T0 T1 TX TZ TB TC TG IG IK` as `Option<f64>` values. A repeated attribute in one entry is `SAF0113`. Times and counts are doubles, as the annex says; an integer below 2^53 is exact.
- A port also has the state-dependent, state- and path-dependent (`COND`, `COND_DEFAULT`, `RISE`, `FALL`) and path-dependent (`IOPATH`, `IOPATH_DEFAULT`) toggle attributes, with the conditional expressions as trees. The `COND_DEFAULT` items follow the rule of the annex (`SAF0114`).
- A `LEAKAGE` holds state-dependent timing items with `T1` and `T0`.
- A `VIRTUAL_INSTANCE` is an instance with a type string and ports only.
- A library forward file has libraries, modules, port declarations and the state, path and SDPD directives. A port declaration is read in the form of the grammar (`(PORT name directive...)`) and in the form of the annex example (`(PORT (name directive...) ...)`, `SAF0130`).
- An RTL forward file has instance declarations with port and net mappings (RTL name, mapped name and for a port an optional type string).

A conditional expression is a tree of `Expr`. A chain of one operator, `A * B * C`, is one node with all its operands, and a parenthesised operand is a node of its own. The depth of a tree is the nesting of parentheses and `!` only.

`Saif::stats` counts the constructs of a file by name.

## Names

A name is kept as the file spells it. The escapes follow I.2.9: a backslash and the character after it stand for that character, so `mod\/net` is one name with a `/` in it, and `a\b\c` is `abc`. A divider that a backslash escapes does not split a path.

`Saif::walk_entries` calls a function for every net and port entry of a backward file, in file order, and gives:

| Field | Meaning |
|---|---|
| `scope` | the path of the instance from the top, as the file spells it, joined with the divider of the file |
| `local` | the name of the entry as the file spells it |
| `file_name` | `scope`, the divider and `local` |
| `normalised` | every segment decoded and joined with `/`; a `/` or `\` inside a segment is written `\/` or `\\` |
| `bus_bit()` | the bus bit of `local`, if it has one |

The walk covers the entries of a backward file only. The names of an RTL forward file stay as spelled; a caller normalises them with `names::normalised` and the divider of the header.

A bus bit is a trailing `[number]` of the last segment. It is written plain (`d[3]`) or with escaped brackets (`d\[3\]`), and `BusBit::escaped` says which. Both forms have the same normalised name, `d[3]`, so a caller can state which rule matched. A name such as `d[x]`, `d[3]x` or `d\[3]` has no bus bit.

## A file of Verilator

Verilator 5.052 writes a backward file with `--trace-saif`. Its header has `SAIFVERSION "2.0"`, `DIRECTION "backward"`, `PROGRAM_NAME "Verilator"`, `DIVIDER /` and `TIMESCALE` as one word (`1ps`), and no `DESIGN`, `DATE`, `VENDOR` or `PROGRAM_VERSION`: the reader accepts it with two notes (`SAF0122`, `SAF0119`). The file starts with a `//` comment line (`// Generated by verilated_saif`), and `DURATION` is the last item of the header. The first instance is `TOP`, with the signals of the top module of the model, and the instances nest as in the design. Each instance has one `NET` construct with one entry per bit, `(T0 n) (T1 n) (TZ 0) (TX 0) (TB 0) (TC n)`, and no `PORT` or `IG`. A bus bit is written `name\[i\]`. A name with a `/` in it (a flat netlist) is written without an escape, so it reads as a path of several segments, and its normalised name is the same text.

The writer sees only the state it is given: a signal that is 1 when the file opens counts one transition (its value before the first state is 0), and the time between two states counts for the value of the first. `T0` is `DURATION` minus `T1`. The instance of a cell holds its pins and the internal nets of its model, so a file of a flat netlist has far more entries than nets.

## Limits

- A name that occurs more than once in the nets of one instance, or in its ports, is kept and reported once, with the count and the first names (`SAF0118`). Two spellings are one name when their escapes removed are equal: `a\[3\]` and `a[3]`.
- Instances nest to at most 256 levels, and the parentheses and `!` of a conditional expression to 128 (`SAF0115`). The length of an operator chain is not limited.
- A file with more than 100 errors stops after the hundredth (`SAF0116`). The reader never panics on file content, and no number in the file sizes a buffer.
- The result is the same on every run. The model holds the entries and nothing else; the memory is the text, which the caller holds, plus the model. A net is a record of 96 bytes and a port one of 144 bytes, each with its name, and an operand of a condition is 32 bytes with its name. The lists of an instance, of an RTL declaration and of a library are shrunk to their length at the end of their construct, so the model holds no spare capacity there. The measured cost is on the [SAIF reader](/design/formats-and-io/saif/) page.

## Coverage

The reader classifies every keyword of Table I.1 and every syntax box of Annex I. The table is on the [SAIF coverage](/coverage/saif/) page, generated from `sc_saif::CONSTRUCTS`. The reader has no ignored class: every construct goes into the model. A form that the grammar does not have and the reader accepts is a row of its own, with its note code. The codes `SAF0101` to `SAF0132` are in the [code reference](/reference/codes/).

Code: `crates/sc-saif/`.
