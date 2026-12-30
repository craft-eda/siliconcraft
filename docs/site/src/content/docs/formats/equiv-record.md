---
title: Equivalence record
description: The text file of register facts that synthesis writes and the netlist check reads as hints for its register map.
---

## Read and written

`io.write_equiv_record` writes the file `equiv-record` from the register facts that `dce` stage applied: the registers its hold step proved constant, and the constant and merged registers of the register correspondence. `equiv.netlist` reads it through its `record` parameter. The format is our own. The writer is in `sc-app` and the reader is `sc_equiv_search::record`.

The record is an untrusted input of the sign-off. An entry only proposes what stands for a register in the netlist, and the check proves it like any other claim. So a wrong or stale entry cannot make a wrong verdict. When claims fail, the check looks for wrong entries, starts again without them and names them (`EQV0039`). A missing entry costs time, or a proof when the samples do not show the relation. The hash of the file is one of the input hashes of the verdict.

## Form

The file is text, one entry on each line. The first line is the version header `equiv-record 1`; a file with another first line is ignored as a whole and counted. A blank line is skipped and a line that starts with `#` is a comment. Every other line is one entry. Words are separated by white space.

A name is the flat name of a register bit of the golden side, the register that synthesis removed or merged: the register bit as the source declares it (`q[3]`, `mem[2][7]`, or `q` for a one-bit register), with the path of its instance in the flat body before it, separated by `/` (`u_core/q[3]`). It is built and read with the hierarchical name API of `sc_core::hier_name` in its flat form. The reader spells the path as the golden names are spelled, with `.` between instances, and looks the name up among the register bits of the golden side. An entry with a name that no bit or more than one bit claims is not used.

| Construct | Form | Meaning | Reader |
|---|---|---|---|
| Header | `equiv-record 1` | The version; the first line. | Another first line: the file is ignored, counted in `record-bad-header` and reported as `EQV0026`. |
| Comment | `# text` | Nothing. | Skipped. |
| `const` | `const <name> <0\|1>` | The register bit holds the value after the reset phase. | The entry of the bit in the register map is the constant. |
| `merge` | `merge <name> <name> <same\|inverted>` | The first bit equals the second, or is its complement. | The entry of one bit holds for the other too, or its complement does. |
| Unknown kind | any other first word | None. | Counted in `record-unknown-kind`. |
| Bad name | a name that is empty, has an empty path segment or is a range selector | None. | Counted in `record-bad-name`. |
| Bad value | a value other than `0`, `1`, `same` or `inverted`, or a wrong number of words | None. | Counted in `record-bad-value`. |

Lines that are ignored for any of these three reasons are reported once as `EQV0027`, with the count of each and the number of the first such line. A merged register can still have a flop in the netlist, when something reads it. The check then takes the merge as an entry of that flop ([One check for each cone](/design/equivalence-check/cones/#the-register-map)).

The counts of a run with a record are in `stats.json`: `record-entries` (entries read), the three counts above, `record-bad-header` and `map-left-out` (the wrong entries and names that the register map leaves out). The entries that the register map took are the rows of `points.tsv` that name `record`.

## Where the entries come from

Each entry names registers of the golden side by flat name. A fact that holds for a module is written once for every occurrence of the module in the whole design, with the path of the occurrence in front of the name. Entries that cannot be named on one line are counted in `unnamed` of the output of `io.write_equiv_record` and left out. Facts are recorded only with `synth.scorr` on; with facts and the knob off, `dce` stage says so with `SYN0608`.

The design page [One check for each cone](/design/equivalence-check/cones/#the-register-map) says how the record, the names and the samples make the register map.
