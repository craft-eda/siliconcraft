---
title: SAIF
description: The SAIF switching activity reader.
---

## Read

`sc_saif::read` reads a SAIF file of any of the three kinds of Annex I of IEEE Std 1801-2018 [@ieee1801-2018, Annex I]: the backward file (the switching activity of a simulation), the library forward file (the state and path directives of the cells) and the RTL forward file (the mapping of RTL names to gate-level names). There is no writer. The reader is in the crate `sc-saif`; the reasons for it are on the [SAIF reader](/design/formats-and-io/saif/) page.

## Kind of file

The kind follows from the header:

| `SAIFVERSION` | `DIRECTION` | Kind | Content after the header |
|---|---|---|---|
| one string | `backward` | backward | `INSTANCE` and `VIRTUAL_INSTANCE` |
| two strings, the second `lib` or `LIB` | `forward` | library forward | `LIBRARY` |
| one string | `forward` | RTL forward | `INSTANCE` |

Any other pair is `SAF0112`. A construct of another kind of file is `SAF0109`.

## Header

The header items can be in any order. `SAIFVERSION` and `DIRECTION` are required, and `DURATION` in a backward file. A backward header has `TIMESCALE` and `DURATION`; a forward header has neither (`SAF0109`).

- `DIVIDER` is `/` or `.`. An absent or empty value takes the default `.` (`SAF0120`).
- `TIMESCALE` is a factor of 1, 10 or 100 and a unit of `s`, `ms`, `us`, `ns`, `ps` or `fs`. An absent or empty value takes the default 1 ns (`SAF0120`). A factor and unit written as one word (`10ps`) are split, with a note (`SAF0122`). `Timescale::femtoseconds` gives one time value in femtoseconds.
- `DESIGN`, `DATE`, `VENDOR`, `PROGRAM_NAME` and `PROGRAM_VERSION` are strings. The model has `None` for an absent or empty one, and one note names them (`SAF0119`).
- A version other than `2.0` is read by the grammar of 2.0, with a note (`SAF0121`).

## Model

A backward file is a tree of instances. Each instance has its nets, ports, leakage specifications and child instances, in file order. The nets of all `NET` constructs of an instance are one list, and so are its ports.

- A net or port has the simple attributes `T0 T1 TX TZ TB TC TG IG IK` as `Option<f64>` values. A repeated attribute in one entry is `SAF0113`. Times and counts are doubles, as the annex says; an integer below 2^53 is exact.
- A port also has the state-dependent, state- and path-dependent (`COND`, `COND_DEFAULT`, `RISE`, `FALL`) and path-dependent (`IOPATH`, `IOPATH_DEFAULT`) toggle attributes, with the conditional expressions as trees. The `COND_DEFAULT` items follow the rule of the annex (`SAF0114`).
- A `LEAKAGE` holds state-dependent timing items with `T1` and `T0`.
- A `VIRTUAL_INSTANCE` is an instance with a type string and ports only.
- A library forward file has libraries, modules, port declarations and the state, path and SDPD directives. A port declaration is read in the form of the grammar (`(PORT name directive...)`) and in the form of the annex example (`(PORT (name directive...) ...)`).
- An RTL forward file has instance declarations with port and net mappings (RTL name, mapped name and for a port an optional type string).

The annex example of I.3.10.3 writes the path-dependent item of a state- and path-dependent toggle as `(IOPATH B) (TC 2)`, while the grammar of I.3.9 writes `(IOPATH B (TC 2))`. The reader reads both to the same model and counts the first form in a note (`SAF0123`).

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

A bus bit is a trailing `[number]` of the last segment. It is written plain (`d[3]`) or with escaped brackets (`d\[3\]`), and `BusBit::escaped` says which. Both forms have the same normalised name, `d[3]`, so a caller can state which rule matched. A name such as `d[x]`, `d[3]x` or `d\[3]` has no bus bit.

## Limits

- A repeated name in the nets of one instance, or in its ports, is kept and reported once, with the count and the first names (`SAF0118`).
- Instances nest to at most 256 levels and conditional expressions to 128 (`SAF0115`).
- A file with more than 100 errors stops after the hundredth (`SAF0116`). The reader never panics on file content, and no number in the file sizes a buffer.
- The result is the same on every run. The model holds the entries and nothing else; the memory is the text plus the model.

## Coverage

The reader classifies every keyword of Table I.1 and every syntax box of Annex I. The table is on the [SAIF coverage](/coverage/saif/) page, generated from `sc_saif::CONSTRUCTS`. The reader has no ignored class: every construct goes into the model. The codes `SAF0101` to `SAF0123` are in the [code reference](/reference/codes/).

Code: `crates/sc-saif/`.
