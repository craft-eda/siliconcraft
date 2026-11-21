---
title: Equivalence record
description: The text file of register facts that synthesis writes and the netlist check reads as candidate lemmas.
---

## Read and written

`io.write_equiv_record` writes the file `equiv-record` from the register facts that `synth.remove_unread` applied: the registers its hold step proved constant, and the constant and merged registers of the register correspondence. `equiv.netlist` reads it through its `record` parameter. The format is our own. The writer is in `sc-app` and the reader is `sc_equiv_search::record`.

The record is an untrusted input of the sign-off. An entry only proposes a candidate lemma that the induction proves like any other, so a wrong or stale entry is refuted and dropped, and a missing entry costs only a proof. The hash of the file is one of the input hashes of the verdict.

## Form

The file is text, one entry on each line. The first line is the version header `equiv-record 1`; a file with another first line is ignored as a whole and counted. A blank line is skipped and a line that starts with `#` is a comment. Every other line is one entry. Words are separated by white space.

A name is the flop of one register bit as the written netlist names its instance: `q_reg[3]`, `u_core/q_reg`, `mem_reg[2][7]`. It is the name that `sc_core::reg_name` builds, with the path of the instance in the flat body before it. The reader pairs it with the register bit of the golden side by the same rule as the register pairing of the check. A name that no bit or more than one bit claims is counted as unpaired.

| Construct | Form | Meaning | Reader |
|---|---|---|---|
| Header | `equiv-record 1` | The version; the first line. | Another first line: the file is ignored, counted in `record-bad-header`. |
| Comment | `# text` | Nothing. | Skipped. |
| `const` | `const <name> <0\|1>` | The register bit holds the value after the reset phase. | Becomes the candidate that the bit is the constant. |
| `merge` | `merge <name> <name> <same\|inverted>` | The first bit equals the second, or is its complement. | Becomes the candidate that the two bits are equal, or opposite. |
| Unknown kind | any other first word | None. | Counted in `record-unknown-kind`. |
| Bad name | a name that is empty, a range selector or has no identifier | None. | Counted in `record-bad-name`. |
| Bad value | a value other than `0`, `1`, `same` or `inverted`, or a wrong number of words | None. | Counted in `record-bad-value`. |

The counts of a run with a record are in `stats.json`: `record-entries` (entries read), the three counts above, `record-unpaired`, `candidates-record-const`, `candidates-record-merge` and `candidates-holds-in-record` (how many of the hold candidates, which simulation proposes for registers that no pair covers, the record proposes as well).

## Where the entries come from

Each entry names registers of the flat body. A fact that holds for a module is written once for every occurrence of the module in the flat body, with the path of the occurrence in front of the name. Entries that cannot be named on one line are counted in `unnamed` of the output of `io.write_equiv_record` and left out.

The design page [Equivalence check](/design/equivalence-check/) says where the candidates of the record come in the order of the search.
