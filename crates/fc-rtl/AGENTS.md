# fc-rtl

## Purpose

Layer 3, see `xtask/layers.toml`. The RTL side: the slang AST JSON reader, the own mapping rules into the equivalence model (`map/`), the construct table. Codes `EQV0100` to `EQV0199`. The mapping is written from the IEEE 1800 text and the spec, never from Yosys output, the slang worker exchange or the Word IR.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `craft-api`, `craft-core`, `craft-aiger`, `craft-slang`, `craft-worker`. `craft-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It may not use `craft-word`, `sc-check`, `craft-sat`, `craft-bit`, `craft-kernel`, `craft-db`, `craft-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/craft-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Tests

- `./dev cargo nextest run -p fc-rtl`
- Feature `testing` holds `fuzz_one` and fakes.
- Every mapping module exports `SUPPORTED` (`craft_api::coverage::Construct` rows, `Supported` or `Ignored`, enum as context and value as name); `constructs()` is the inventory `data/slang-kinds.tsv` with the listed kinds `Supported` and the rest refused (`EQV0101`). Regenerate the inventory with `cargo xtask equiv kinds` under `nix develop .#synth`.
- `tests/it/read.rs` reads the recorded worker output `tests/ast/*.json` (from `tests/rtl/read_*.sv`; `cargo xtask equiv record|check|control|measure`, all under `nix develop .#synth`) and damaged copies of it. Fixtures are rewritten only by `equiv record`.
- The reader (`json.rs`) refuses nesting above `MAX_DEPTH` from a linear pre-scan of the bytes before `serde_json` runs (`EQV0106`), parses on a thread with a stack for that depth, and resolves links by address inside the file. Addresses never appear in a result or a dump. External crates: `serde`, `serde_json` (`unbounded_depth`), listed in `[isolated.equiv.external]`.
- `tests/it/map_expr.rs` maps the recorded `tests/ast/expr_*.json` (from `tests/rtl/expr_*.sv`, recorded with `cargo xtask equiv record --case <name>` under `nix develop .#synth`) and evaluates the resulting nodes.
- `tests/it/map_stream.rs` compares the mapping of `tests/rtl/stream_*.sv` with the tables `tests/sim/stream_*.txt` that a simulator printed (how: `data-sources.toml`), with constants the compiler evaluated, and with values by hand.
- `tests/it/map_hier.rs` maps the recorded `tests/ast/hier_*.json` (from `tests/rtl/hier_*.sv`) with `map::map` and checks names, modules, drivers and refusals.
- `iface_refs.rs` gives each member that a name reaches through an interface port or a later interface instance a symbol of its own, from the member `path` of the name (written by our slang patch, `nix/slang-interface-arrays.patch`), when a file is read. `tests/it/map_iface.rs` checks interface arrays (`tests/rtl/iface_*.sv`) with tables of a simulator, as `map_stream.rs` does.
- `iface_types.rs` gives the names through an interface the types of the body that has the parameters of their instance, after `iface_refs`. `tests/it/map_types.rs` checks it and the type parameters of packages (`json.rs`) on `tests/rtl/type_*.sv`.
- `map::facts` records the facts for the check (enum registers, `unique`/`unique0`/`priority` cases) and places them on register bits after each body; `map_proposing` returns them. A fact never changes the model or refuses a design: a type or case the rule cannot read gives no fact. `tests/it/map_facts.rs` checks them on `tests/rtl/hier_facts.sv` and `net_facts_cast.sv`.
- `map::reset` (trusted) checks that every asynchronous reset value of the mapped modules is a constant in every instance (`EQV0126`); `proc_ff` passes one that its module does not fold as a signal (`Reg::async_rst`). A new op that makes a value without operands varies there by itself; one with wiring semantics goes into `Walk::sources`. Tests: `src/map/reset/tests.rs`, `ff_rst_*` in `tests/it/map_ff.rs`.
- `map::compact` rewrites the wiring of every finished module so that a loop of writes costs its elements and not the whole variable each time. It is on the verdict path: every signal that a register, instance, port or name reads keeps its value and its x. `src/map/compact/tests.rs` compares random modules before and after; a new wiring op belongs there too.
- `tests/it/map_forms.rs` checks computed elements in targets, constants with x bits in concatenations, dead defaults, `$clog2` of parameters, drive strengths, interface ports on the top module and the names of registers that are members of a struct (tables of a simulator in `tests/sim`, x by hand).
- Design pages: `design/equivalence-check/index.md`, `rtl-mapping.md`.
- Wires (`map/wires.rs`): an `inout` port of a body is a wire net (`ExprCtx::wire_syms`, no signal); the connection of an `inout` port or pin is read in wire mode as an lvalue of `inout` ports, and an input pin of a cell on wire bits is a load (no connection), an output pin a driver. Logic on an `inout` port is `EQV0197`, a connection not made of `inout` ports `EQV0198`. Tests: `tests/it/map_wires.rs` on `tests/rtl/wires_*.sv`. Design page: `design/equivalence-check/wires.md`.
