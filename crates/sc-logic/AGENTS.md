# sc-logic

## Purpose

Layer 1 (same-layer exception: `sc-aiger`), see `xtask/layers.toml`. The one copy of the logic facilities and the ports of published logic synthesis algorithms (ABC, mockturtle, kitty). It holds:

- `lit.rs`, `strash.rs`, `net.rs`: the XAG (`Xag`: AND and XOR gates with complemented edges, node 0 the constant, inputs next, gates in creation order, so a node number is a topological order and IDs are dense). Every gate is made through `fold_and` or `fold_xor` and looked up in a `StrashTable`, so the network is hashed on creation. `cleanup_dangling` (rebuild from the outputs), `recover_xors` (three-AND XOR shapes back to XOR, priced by `Prices`), `from_aig` and `Xag::to_aig` (through `sc-aiger`), `simulate` (exhaustive rows of words) and `isomorphic` (node for node from the outputs). The key holds a `tag` (a datapath region of the Bit IR); gates with different tags never merge.
- `tt.rs`: truth tables of any size in words. `npn.rs`: NPN classes of up to 6 variables on `u64` tables with the transform that gives the canonical form (`canonical`, `canonical_all`, `apply`, `between`, `signature`). This is the copy that `sc-synth` `matchlib/npn.rs` is pointed to at the BO8 switch; no other copy is added.
- Two network types, no third: `Xag` is the immutable hashed network; `IncAig` is the one mutable network for in-place passes. A port that needs mutation uses `IncAig`, never a new type.
- `cut.rs`: priority k-feasible cuts with truth tables (`CutStore`, `CutParams`, `CutOrder::Abc` and `CutOrder::Mockturtle`, `enumerate`), over the `CutGraph` trait so they run on the `Xag` and on `IncAig`. Cuts are kept by node until `forget`, as ABC keeps them while the network changes. `tt::expand` stretches a cut table to the leaves of a merged cut. `sc-synth`'s cut layer is separate until the BO8 switch.
- `inc.rs`: `IncAig`, the mutable AIG of the node passes (ABC `Abc_Aig`): ids never reused (constant, inputs, outputs, ANDs), fanout lists, levels and reverse levels with their incremental update, `replace` with the cascade of merged fanouts, `delete_node`, `mffc_label` (the MFFC with a fanin boundary). The one implementation of the MFFC and of required levels; later node passes (BO3, BO5) use it.
- `rwr.rs`, `rwr_data.rs`: ABC `rewrite` (`rewrite`, `RewriteParams`, `Library`, `Npn4`): the class table of `Extra_Truth4VarNPN` (its transform, not the one of `npn.rs`), the 4-input subgraph forest (data copied from `rwrUtil.c`), `Rwr_NodeRewrite` and the DAG-aware pricing. Parity is node for node with `rewrite` and `rewrite -z` of ABC. `from_aig` gives the node order of ABC after `read_aiger; strash` (gates in file order, then a walk from the outputs with the lower fanin first), because the pass visits nodes in that order. Exact synthesis for classes the forest lacks and mockturtle `cut_rewriting` are not ported.
- `isop.rs`, `factor.rs`: ISOP of a truth table (`isop`, `isop_between`: Minato-Morreale, the cover of the function or of its complement, whichever is smaller, as `Kit_TruthIsop`) and algebraic factoring of a cover into a decomposition graph (`factor`, `truth_to_graph`, `DecGraph`: quick divisor by a level-zero kernel, division, best-literal split), ported from ABC `kitIsop.c`, `kitFactor.c`, `kitSop.c`, `kitGraph.c`. Cubes are `u32` with two bits per variable (bit `2k` negative, `2k + 1` positive); at most 15 variables in the factoring. Kitty `isop.hpp` and mockturtle `sop_factoring` map to these, no second copy.
- `dec.rs`: the pricing (`count_new`, `Dec_GraphToNetworkCount`) and building (`build`) of a decomposition graph in an `IncAig`, over the `DecShape` trait; `rewrite` and `refactor` share it.
- `refactor.rs`: ABC `refactor` (`refactor`, `RefactorParams`: cone size 10, `-M`, `-l`, `-z`): reconvergence-driven cut (`cut::reconv_cut`, ABC `abcReconv.c`), cone table, ISOP, factoring, DAG-aware pricing with the level rule. Parity is node for node with `refactor` and `refactor -z`. Not ported: don't cares (`-d`, containing cone) and mockturtle `refactoring` (its driver pass in `nix/mockturtle-driver` does not exist yet: it runs `balance` and `sop-balance` only; the port needs the driver pass, `dsd_decomposition` and kitty `decomposition.hpp` first).
- `parity.rs`: the harness for the ports (below).
- `balance.rs`: arrival-driven balancing of AND and XOR supergates (`balance`, `levels`, `depth`), ported from ABC `abcBalance.c` and mockturtle `xag_balancing.hpp`; serial and sized by the network. Parallel work comes from the windows of the rewrite driver when the pass is wired in.

Choice recorded (root rule on crates): ISOP, DSD and factoring. crates.io was searched (`isop`, `truth table`, `boolean decomposition`, `logic synthesis`, 2026-11-28): `volute` (truth tables and sums of products, kitty terms) has no ISOP in the order and cube form that parity with ABC needs, no factoring and no DSD; `espresso-logic` binds the C Espresso minimiser (a different heuristic, a C build); the rest are unrelated or whole flows. Written here instead, from the read sources.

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
