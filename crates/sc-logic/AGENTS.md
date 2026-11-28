# sc-logic

## Purpose

Layer 1 (same-layer exception: `sc-aiger`), see `xtask/layers.toml`. The one copy of the logic facilities and the ports of published logic synthesis algorithms (ABC, mockturtle, kitty). It holds:

- `lit.rs`, `strash.rs`, `net.rs`: the XAG (`Xag`: AND and XOR gates with complemented edges, node 0 the constant, inputs next, gates in creation order, so a node number is a topological order and IDs are dense). Every gate is made through `fold_and` or `fold_xor` and looked up in a `StrashTable`, so the network is hashed on creation. `cleanup_dangling` (rebuild from the outputs), `recover_xors` (three-AND XOR shapes back to XOR, priced by `Prices`), `from_aig` and `Xag::to_aig` (through `sc-aiger`), `simulate` (exhaustive rows of words) and `isomorphic` (node for node from the outputs). The key holds a `tag` (a datapath region of the Bit IR); gates with different tags never merge.
- `tt.rs`: truth tables of any size in words. `npn.rs`: NPN classes of up to 6 variables on `u64` tables with the transform that gives the canonical form (`canonical`, `canonical_all`, `apply`, `between`, `signature`). This is the copy that `sc-synth` `matchlib/npn.rs` is pointed to at the BO8 switch; no other copy is added.
- `parity.rs`: the harness for the ports (below).
- `balance.rs`: arrival-driven balancing of AND and XOR supergates (`balance`, `levels`, `depth`), ported from ABC `abcBalance.c` and mockturtle `xag_balancing.hpp`; serial and sized by the network. Parallel work comes from the windows of the rewrite driver when the pass is wired in.

Choice recorded (root rule on crates): truth tables and NPN. `volute` (crates.io, kitty terminology, `npn_canonization`) exists; it is not used because the canonical form must be the one of the existing mapper tables (smallest `u64` of the class, a fixed order of transforms) and the transform must be a typed value we own. The code follows kitty's definitions (`dynamic_truth_table`, `exact_npn_canonization`).

## Parity harness

Reference outputs are data in `tests/data/<pass>/` (`index.tsv`: name, input, expected, tool, command, commit, date; inputs `<name>_in.aig`, outputs `<name>_out.aig`). CI never runs ABC. An ignored test for each pass (`nix develop .#ref -c cargo nextest run -p sc-logic --run-ignored only`) runs the tool of the nix pin (`SC_ABC`, `nix/abc.nix`) as a process and rewrites the data. To add a port: add its inputs to `parity::raw_inputs` or a new list, record rows with `parity::regenerate`, test with `parity::check(&parity::data_dir(), "<pass>", Compare::Isomorphic | Compare::Equivalent, &|aig| ...)`. Where the tool is deterministic compare node for node; otherwise by function (exhaustive up to 16 inputs, seeded patterns above).

## Invariants

- Dependencies: `sc-aiger` and `sc-api` only. SAT only through `sc-sat`; no own solver, not even a small one for tests. The first SAT port (BO6 sweeping) adds `sc-sat` and moves the crate to the layer that allows it (`sc-sat` is layer 3). Simulation: exhaustive truth tables of small inputs stay here (a truth-table facility); anything larger goes through `sc-sim`, added the same way.
- Deterministic: no `HashMap` iteration in any output (tables are only looked up), IDs in creation order, the same calls give the same network.
- Every ported file or function names the source (repo, path, commit) in its doc comment and has a row in `docs/references.toml` when it cites a paper.
- No unknown input is dropped: `from_aig` refuses latches and properties.
- Tests: write them first, assert values, and prove each rule by a mutation (a change of the rule that makes a test fail).

## Test

`nix develop -c cargo nextest run -p sc-logic`.
