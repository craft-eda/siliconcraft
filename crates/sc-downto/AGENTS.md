# sc-downto

## Purpose

Layer 2, see `xtask/layers.toml`; same-layer exception: `sc-frontend`, for the exchange model and its check. Links the VHDL library `downto` in-process and runs its `design` stage for one top entity. `elaborate()` returns the names of the top unit and its ports with their modes (`Top`, `Port`). `exchange()` returns the design as an exchange (`src/adapter/`). Both take `Options`: the language standard, the relaxed rules and the regions to skip (`src/regions.rs`). Both return the reason that there is no result (`Failure`). Both run in `guard::run`, on a thread of their own with a stack of 256 MiB, and a panic there is a `Failure::Internal`. No command and no other crate uses it; VHDL is read through `sc-ghdl`.

- `downto` is a git dependency pinned to a rev in the workspace `Cargo.toml`. It brings its own STD and IEEE packages as text in the binary (notice in `THIRD-PARTY-NOTICES`).
- Has no codes. A finding carries the diagnostic of `downto` with its `DT` code, and an unsupported use has its construct in words.
- Use only the public API of `downto`. A gap in it is work in `downto`, not a copy of its code here.
- Test: `./dev cargo nextest run -p sc-downto`. `differential.rs` reads the recorded cases of `sc-frontend`; a new case there has to be listed in it.

| Module of `src/adapter/` | Maps |
| --- | --- |
| `structure` | parameters, ports, signals, blocks, instances |
| `shape` | types and the bits of constants |
| `expr` | names, constants, aggregates, conversions |
| `ops` | predefined operators |
| `packages` | operations of the IEEE packages |
| `stmt` | concurrent assignments; refuses processes |
| `scan` | attributes and directives, found in the syntax tree |

## Invariants

- A public function that calls `downto` or the adapter does all of it inside `guard::run`: a panic of the frontend must not reach the caller, and `downto` recurses once for each level of nested declarations. `guard::MAX_NESTING` is the limit, and the stack holds it (`deep.rs`).
- The id of a source in `downto` and the file id in the exchange are its position in the slice of the caller.
- `regions::skip` keeps the length and the line ends of a source, so a place in what `downto` read is a place in the text of the caller. The spellings of the directives are one table there, which `scan` uses too.
- An error of `downto` is never dropped: a design with one gives `Failure::Sources` with every finding. Warnings and notes of a good design are in `Top::findings` or in the diagnostics of the exchange.
- Nothing is left out in silence. What is not mapped goes through `Adapter::report` or `refuse`, and one use fails the whole call. What has no effect on the logic goes through `Adapter::ignore` with a row of the VHDL construct table.
- An operator of an IEEE package means what the body of the package computes, width and index range included (`Dim::up`, `Dim::down`, `Val::ranged`). `meaning.rs` checks each one against constants that `downto` evaluates; add a case with each new operator.
- An expression of the exchange has one parent, so an operand that is used twice goes through `Adapter::once` and each further use through `Adapter::again`. Never map an operand a second time: the work would double at each level (`scaling.rs`).
- `Val::logic` has the constant `std_ulogic` elements of a value, which its bits cannot hold. An operation that drops them must not give a value that a comparison could read as driven: `Adapter::call` marks such a result with `MAYBE` for a metavalue in an operand, and a comparison with `MAYBE` is refused. It does not do so for a weak value, so an operation that copies elements (a shift, a rotation, `resize`) sets `logic` itself.
- The adapter looks at each source once and searches in sorted tables. A search of the whole file or unit for each item is quadratic.
