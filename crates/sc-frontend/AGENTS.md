# sc-frontend

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-kernel` and `sc-worker`, its same-layer exceptions. Owns the RTL frontend: the `rtl` checkpoint extension, the slang exchange, the construct table and the lowering to the Word IR.

- Depends on `sc-api`, `sc-core`, `sc-db` (the library set that library cells come from, and the extension trait), `sc-word` (the Word IR, `NONE`) and `sc-worker` (the exchange trait). The `testing` feature exposes the exchange builder (`exchange::build`) and the fuzz entry point (`fuzz`) to other crates' tests and to `fuzz/`.
- Codes use the prefix `RTL`, in `CODES` (`src/codes.rs`).
- The `rtl` checkpoint extension (`rtl.rs`) holds the RTL source texts. `slang::elaborate` runs the worker on them. `sc-fake-slang` (`src/bin`) is the worker for CI: a header `sc-fake/exchange.json` is its answer, `sc-fake/mode` is `crash`, `exit3` or `exit4`.
- The commands that use this crate, `rtl.read` and `synth.elaborate`, are in `sc-app` (`synth/`); `rtl.read` raises `RTL0001`, `RTL0003`, `RTL0007` and (through `Rtl::new`) `RTL0002` and `RTL0004` to `RTL0006`, `synth.elaborate` raises `RTL0008` to `RTL0010`.
- Test: `nix develop -c cargo nextest run -p sc-frontend`. `tests/fixtures.rs` checks the exchanges that the pinned slang worker wrote (`tests/exchange/`, from `tests/rtl/`) and `workers/slang/kinds.tsv` against the construct table; it does not run the worker.

## Invariants

- The exchange reader never panics on its input.
- Every construct record is classified: supported, ignored with a note, or error.
- Lowering writes nothing to the design when it fails.
- No `HashMap` iteration order reaches an output.
- Lowering never panics on a checked exchange and never recurses on expression depth or hierarchy: `lower::expr::expr`, the left sides (`lower::lvalue`), the type leaves (`lower::name`) and the placeholder chains (`lower::driver`) walk with explicit stacks or loops.
- Every bit of a module has at most one driver (`RTL0202`); a read goes through a placeholder that `Drivers::resolve` replaces in one `replace_uses_map` and one `kill_ops`, so the cost is linear in the module. A variable that only plain `always` procedures write, each assigning all of it before reading it, is a temporary of each and no driver (`lower::temp`).
- The `init` of a net is a driver (IEEE 1800-2023 10.3.1); the `init` of a variable is a default for undriven bits.
- A module reports the errors of both passes and the run goes on; a module whose callee failed is skipped with one note (`RTL0231`). Diagnostics are sorted by place, code and message, without repeats.
- A cycle of bitwise ops that exists only by width is rewritten bit by bit (`lower::split`); a loop between bits stays for the verifier.
- Names of Word modules come from the exchange only: the first module of a definition keeps its name, later ones are `<def>__<k>`, and no name is a definition or library cell name of the exchange.
- The unknown-value note `RTL0225` is folded in `Fold`, with the construct notes, and is raised for an undriven read of a four-state variable as well.
- Procedures are lowered by symbolic execution on an explicit stack of tasks (`lower::stmt`), never by recursion on the nesting of statements or calls: `if` and `case` run each branch on a copy of the state and merge, loops unroll up to `frontend.unroll_limit`, calls inline. Every write is guarded by the paths that are still live, and the constants that a loop condition needs are the known constants of the live paths (`State::ctl`).
- A procedure drives the union of the bits that its statements write, found before it runs (`lower::proc::unit`), and drives each range once, whole: `Drivers::drive` takes a whole piece.
- A code of the lowering has one meaning: a new case of a procedure gets a new code, and the number of a deleted code is never used again.
- Four-state values are not carried: an x bit, a division by zero, a compare with an x operand and an index out of range give `word.dontcare` for a four-state result type and 0 for a two-state one; a z bit is `RTL0201` unless it is the idle arm of a tri-state driver (`lower::tristate`).
- An unpacked array or struct has no memory node: it is one packed leaf per element or field, the left bound or first field in the lowest bits, and a value of such a type is the `concat` of its leaves (`lower::array`, `lower::name`). The storage in bits is computed in 64 bits from the declared ranges before anything is allocated (`RTL0222`), and every loop over elements is bounded by a checked width. A computed index reads a balanced `mux` tree and writes one select per element; an invalid index reads the default of its type, with the initial assignment of each struct member that has one, and writes nothing (IEEE 1800-2023 7.4.5, Table 7-1, 7.2.2). A slice `a[i:j]` with constant bounds is a constant slice of the leaves (`array::read_slice`), and an element of it outside the dimension reads the default and is skipped by a write, with the notes `RTL0259` and `RTL0260`: 7.4.5 defines only an invalid index, so this is our reading, by analogy with 11.5.1.
- A value range of `inside` and of `case inside` is `lo <= a && a <= hi` (`expr::range_hit`), signed only when the value and every bound are (11.8.1, 11.8.2); a `$` bound is `null` in the exchange and makes no compare, and a range with an x or z bound is 0 where the other bound excludes the value and x elsewhere (our reading of 11.4.13 with 11.4.4 and 11.4.7), and in a `case inside` item it never matches (12.5.4); the operands of a `case inside` share one length and sign (12.5, page 321).
- Tri-state drivers of exactly the same bits of a `wire` or `tri` net are merged into one `tristate` (enable `or`, data a priority `mux` in driver order, note `RTL0247`; `Drivers::group_tristate`, `lower::tristate::merge`). Tri-state drivers of overlapping but different bits are `RTL0245`, an instance output that a tri-state driver drives among them is `RTL0246`, two on a `uwire` or a variable are `RTL0248`, data that reads a net that can be z is `RTL0249`, and a tri-state driver and another driver are `RTL0202`.
- A write with a computed index drives the window of the longest static prefix of its left side (`lower::lvalue::written`), and a computed-offset write is clipped to the value it selects from.
