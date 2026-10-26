# sc-frontend

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-kernel` and `sc-worker`, its same-layer exceptions. Owns the RTL frontend: the `rtl` checkpoint extension, the slang exchange, the construct table and the lowering to the Word IR.

- Depends on `sc-api`, `sc-core`, `sc-db` (the library set that library cells come from, and the extension trait), `sc-word` (the Word IR, `NONE`) and `sc-worker` (the exchange trait). The `testing` feature exposes the exchange builder (`exchange::build`) and the fuzz entry point (`fuzz`) to other crates' tests and to `fuzz/`.
- Codes use the prefix `RTL`, in `CODES` (`src/codes.rs`).
- The `rtl` checkpoint extension (`rtl.rs`) holds the RTL source texts. `slang::elaborate` runs the worker on them. `sc-fake-slang` (`src/bin`) is the worker for CI: a header `sc-fake/exchange.json` is its answer, `sc-fake/mode` is `crash` or `exit3`.
- Test: `nix develop -c cargo nextest run -p sc-frontend`.

## Invariants

- The exchange reader never panics on its input.
- Every construct record is classified: supported, ignored with a note, or error.
- Lowering writes nothing to the design when it fails.
- No `HashMap` iteration order reaches an output.
- Lowering never panics on a checked exchange and never recurses on expression depth or hierarchy: `lower::expr::expr`, the left sides (`lower::lvalue`), the type leaves (`lower::name`) and the placeholder chains (`lower::driver`) walk with explicit stacks or loops.
- Every bit of a module has at most one driver (`RTL0202`); a read goes through a placeholder that `Drivers::resolve` replaces in one `replace_uses_map` and one `kill_ops`, so the cost is linear in the module.
- The `init` of a net is a driver (IEEE 1800-2023 10.3.1); the `init` of a variable is a default for undriven bits.
- A module reports the errors of both passes and the run goes on; a module whose callee failed is skipped with one note (`RTL0231`). Diagnostics are sorted by place, code and message, without repeats.
- A cycle of bitwise ops that exists only by width is rewritten bit by bit (`lower::split`); a loop between bits stays for the verifier.
- Names of Word modules come from the exchange only: the first module of a definition keeps its name, later ones are `<def>__<k>`, and no name is a definition or library cell name of the exchange.
- The unknown-value note `RTL0225` is folded in `Fold`, with the construct notes, and is raised for an undriven read of a four-state variable as well.
- Four-state values are not carried: an x bit, a division by zero, a compare with an x operand and an index out of range give `word.dontcare` for a four-state result type and 0 for a two-state one; a z bit is `RTL0201`.
