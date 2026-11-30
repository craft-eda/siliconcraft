# sc-lit

## Purpose

Layer 0, see `xtask/layers.toml`. The text side of the pass tests (contributing page "Writing pass tests", design page `design/platform/pass-tests`): the grammar of one case file, the checker of its `CHECK` lines and the blessing of new `CHECK` lines. It knows no IR, no pass and no runner: a crate that tests a pass reads a case with `Case::parse`, runs the pipeline of `Case::run` on `Case::input`, and gives the printed text to `Case::check`.

- `case.rs`: `Case`, `CaseError`, the parser of the header and of the `CHECK` lines.
- `check.rs`: `Check`, `Kind` and `matches`, the matcher.
- `driver.rs`: `run_case` (the driver of one case for every text form: `EXPECT-DIAG`, the `CHECK` lines, `SC_BLESS=1`, the function check, the recorded reference and the mutation rule), `Outcome`, `Failure` and `Run`, the function a crate writes to run its pipeline. The runners of `sc-synth` (`.sw`, `.sb`) and `sc-logic` (`.aag`) are a `Run` each.
- `bless.rs`: `bless`, the text of a case with the `CHECK` lines of an output.

No dependencies. Test: `nix develop -c cargo nextest run -p sc-lit`.

## Invariants

- A directive line starts with `# ` and an upper-case keyword and a colon; every other line is input. The checker works on lines and on literal text, never on patterns: a `CHECK` text has no variables and no regular expression.
- Directives are `RUN:`, `SDC:` (a constraint file next to the case, named only; the runner reads it), `EXPECT-DIAG:`, `EXPECT-REF:` (`<tool> "<command>" <commit> <file> <compare> <date>`: the recorded output of a published tool, `Reference`), `MUTATE:`, `CHECK:`, `CHECK-NEXT:`, `CHECK-NOT:` and `CHECK-DAG:`. An unknown keyword is an error, never input.
- `CHECK-NOT` and `CHECK-DAG` follow the rules of LLVM FileCheck (a `CHECK-NOT` text may not occur between the previous match and the next one, or the end; a run of `CHECK-DAG` lines matches in any order after the previous match). The module page of `check.rs` says where this crate is stricter.
- `bless` keeps every non-`CHECK` line as it is and writes the new `CHECK` lines last: one `CHECK:` and then one `CHECK-NEXT:` for each next line of the output.

## Recurring mistakes

- Do not add a pattern language. A case that needs one is a case for a property test.
