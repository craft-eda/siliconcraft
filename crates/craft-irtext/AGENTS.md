# craft-irtext

## Purpose

Layer 1, see `xtask/layers.toml`; may use `craft-db`, its same-layer exception. The shared toolkit of the IR text forms (`craft-word` `text/`, `craft-bit` `text/`): spans and reader errors (`span.rs`), the lexer and the layout check (`lex.rs`), the token cursor with the shared syntax of headers, regions and attributes (`cursor.rs`), the printing helpers (`print.rs`), the region plan of a parse (`regions.rs`) and, behind the `testing` feature, the round-trip and mutation harness (`harness.rs`).

- Depends on `craft-api`, `craft-core` and `craft-db`; `proptest` only with the `testing` feature.
- No codes of its own: a `Dialect` carries the syntax code of the IR that uses the toolkit, and the callers pass the other codes.
- Test: `./dev cargo nextest run -p craft-irtext --features testing`.

## Invariants

- The form is line based, canonical and strict: one space between tokens except where `check_layout` says otherwise, two spaces of indent inside braces, `\n` ends every line, no blank lines. Only the canonical form parses.
- The lexer and the cursor never panic on text and never allocate by a number in the text; the token list is bounded by the text size.
- A number has no leading zeros; a string escapes only `\"`, `\\`, `\n` and `\xHH` for control characters other than newline.
- Changing a message here changes the messages of every IR text form: the tests of both IRs assert them.

## Recurring mistakes

- A token or layout rule added for one IR must be off by default in the `Dialect` of the others.
- The printer helpers and the lexer are inverses; a change to one needs the other and a case in `tests`.
