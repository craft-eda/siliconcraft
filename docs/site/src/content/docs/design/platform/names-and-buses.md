---
title: Names and buses
---

## Decision

All readers and writers store names the same way.

- A name is stored as its plain text, without escape characters. Verilog `\a+b ` is stored `a+b`. DEF `a\/b` is stored `a/b`. A writer escapes a name when its format needs it.
- A bus bit is a name plus `bit: Some(i)`. This holds for nets, ports and pins. A scalar whose text contains brackets, such as Verilog `\a[0] ` or DEF `a\[0\]`, is a name with `bit: None`. So the bit `a[0]` and the scalar `a[0]` never collide.
- The declared range of a vector is a `BusTable` row. A writer that finds bits with no bus row declares one range over the bits present: the first bit in net ID order is the msb side, and the range ends at the farthest bit in the direction of the second bit. So bits 3 and 1 give `[3:1]` and bits 1 and 3 give `[1:3]`. Writing and loading again is a fixed point after one round: the load makes the missing bits and a bus row, and the next write and load change nothing. A design with such a net is therefore equal to its reload only after that one round.
- An instance name never has a bit. A flattened hierarchical instance name such as `u1/u2/x` is plain text with the divider in it.
- A constant net is named `<const0>` or `<const1>`. A writer never prints that name as an identifier.
- The DEF writer never escapes `/`. A database name that contains `/` is a hierarchy path of a flattened design, and DEF with `DIVIDERCHAR "/"` reads it as the same flat name.
- The DEF writer escapes `\`, `[`, `]` and `*`, a leading `#` or `"`, and the words `-`, `+`, `(` and `)`. In a group member list it also escapes `%`, the one-character wildcard. It escapes a word that is a keyword at its position: `PIN` as a component, `MUSTJOIN` as a net, a track keyword as a track layer, `RECT` or `POLYGON` as a blockage layer. A name with white space, `;` or a non-ASCII character cannot be written.

## Evidence

- IEEE 1800-2023 6.9.2: a vector net is declared with one range and has every bit of it. A vector with holes cannot be declared, so the writer must declare the span and the loader makes the bits that were missing.
- IEEE 1800-2023 5.6.1: an escaped identifier `\cpu3 ` is the same identifier as `cpu3`. Storing the plain text therefore loses nothing, and two spellings of one name meet in one table entry.
- LEF/DEF 5.8: `BUSBITCHARS` and the escape rules of the format decide how a bus bit is told from a scalar with brackets in its name. Keeping the bit as a separate field makes that choice once, in the reader, and not again in every consumer.

## Revisit when

A format needs two names that differ only in their escaping, or a format can declare a vector with holes.
