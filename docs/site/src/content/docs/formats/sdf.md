---
title: SDF
description: The SDF delay file writer.
---

## Written

`sc_sdf::write` and `sc_sdf::Writer` write SDF 3.0 [@ieee1497-2001]. The command is `io.write_sdf`. There is no reader: the test parser in `sc-sdf` (feature `testing`) reads the subset that is written and refuses everything else. The decisions are on the [SDF writer](/design/formats-and-io/sdf-writer/) page.

## Constructs

| Written | IEEE Std 1497-2001 |
|---|---|
| `DELAYFILE`, `SDFVERSION "3.0"` | 5.1, p. 11; 5.2.1, p. 13 |
| `DESIGN`, `VENDOR`, `PROGRAM`, `VERSION`, `PROCESS` | 5.2.2 to 5.2.9, pp. 13 to 16 |
| `DIVIDER`, `VOLTAGE`, `TEMPERATURE`, `TIMESCALE` | 5.2.7, 5.2.8, 5.2.10, 5.2.11, pp. 15 to 17 |
| `CELL`, `CELLTYPE`, `INSTANCE` (path, empty, `*`) | 5.3, pp. 18 to 19 |
| `DELAY`, `ABSOLUTE` | 5.4.3, p. 26 |
| `IOPATH` with `COND` and edge | 5.4.6, p. 28; 5.4.7, p. 30 |
| `INTERCONNECT` | 5.4.11, p. 33 |
| `TIMINGCHECK`: `SETUP`, `HOLD`, `SETUPHOLD`, `RECOVERY`, `REMOVAL`, `RECREM`, `WIDTH`, `PERIOD` | 5.5, p. 39 to 5.5.13, p. 51 |
| `COND` on a check port, `SCOND`, `CCOND` | 5.5.1, p. 41 |
| delay value lists of 1, 2, 3, 6 or 12 values | 5.4.1, p. 22 |

Not written: `DATE` (the bytes would depend on the clock), `INCREMENT`, `PATHPULSE`, `PATHPULSEPERCENT`, `PORT`, `NETDELAY`, `DEVICE`, `RETAIN`, `CONDELSE`, pulse limits inside a delay value, `SKEW`, `BIDIRECTSKEW`, `NOCHANGE`, labels and timing environments.

## Layout

The text is canonical: two spaces for each level, one construct on a line, cells and entries in the order the writer is given. Header order is `SDFVERSION`, `DESIGN`, `VENDOR`, `PROGRAM`, `VERSION`, `DIVIDER`, `VOLTAGE`, `PROCESS`, `TEMPERATURE`, `TIMESCALE`. A run of path delays is one `DELAY` with one `ABSOLUTE`, a run of checks one `TIMINGCHECK`. A file has single values or `min:typ:max` triples, not both. Times are in the unit of `TIMESCALE`, written exactly; `-0.0` is written as `0`.

## Names

A name is escaped as the standard says [@ieee1497-2001, p. 74]: letters, digits, `_` and `$` as they are, any other printable ASCII character after a backslash, a bit select at the end as it is. `sc_sdf::escape_name` does it. A name with white space or a character outside ASCII is refused (`SDF0006`). A quoted text, such as the cell type, escapes only the double quote; any other backslash in it stands for itself [@ieee1497-2001, p. 4]. A text that ends in a backslash is refused (`SDF0006`).

## Checks of the model

Every cell is checked before its first byte is written. The codes `SDF0001` to `SDF0009` are in the [code reference](/reference/codes/).

Code: `crates/sc-sdf/`, `crates/sc-timing/src/sdf.rs`, `crates/sc-cmd-io/src/sdf.rs`.
