---
title: RTL mapping
description: The inventory of the slang kinds that the equivalence check can meet in gold, and the construct table that says which the RTL mapping supports and which it refuses.
---

## The inventory

The inventory lists every enumerated value of the pinned slang (version 12.1, built by `nix/slang.nix`) that the AST serializer can write [@slang-docs]. It is not the list of the kinds that the frontend's emitter handles, because that list only holds what the frontend supports and so cannot say what the check is missing. It is read from the package root of the pinned slang, which the tool manifest names (`root`):

- Every `SLANG_ENUM` and `SLANG_ENUM_SIZED` enum, and every `enum class` (also nested ones and the `SLANG_BITMASK` flag types), in the headers under `include/slang/ast/`, `include/slang/numeric/` and `include/slang/analysis/`. This covers the kinds of symbols, expressions, statements and timing controls, the operators, the flag types such as `VariableFlags` and `InstanceFlags`, and the enums outside `ast/` that the AST uses, such as `TimeUnit`, `LiteralBase` and `DriverKind`.
- The enum `KnownSystemName` of `include/slang/parsing/KnownSystemName.h`, which lists the system subroutines that slang knows.
- The system subroutine names (`SystemSubroutine`, written `$name`). The headers do not list them: slang generates its table from `scripts/systemnames.txt` of its source. They are read from that file of the pinned source, the first word of each line. A method such as `randomize` has no `$` and is listed only by its `KnownSystemName` value.

`cargo xtask equiv kinds` (needs `nix develop .#synth`) writes `crates/sc-equiv-rtl/data/slang-kinds.tsv` with the columns `enum`, `value` and `header`. The first line of the file records the slang commit, and a test requires it to equal the commit pinned in `nix/slang.nix`. `cargo xtask equiv kinds --check` fails if the file differs from what the pinned slang gives; the nightly job runs it. The file is checked in, so CI needs no slang.

A test of `xtask` checks that every kind in the emitter list of the slang worker (`workers/slang/kinds.tsv`) is in the inventory. The attribute names of that list are not slang enums and are skipped by name.

## The construct table

Every kind of the inventory has one row. `sc_equiv_rtl::constructs()` returns the rows as `sc_api::coverage::Construct` values: the context is the enum, the name is the value, and the support is `Supported`, `Ignored` or `Error` (refused).

The table is the union of the `SUPPORTED` lists that the reader and the mapping modules export: `json` for the structural kinds the reader needs, and `map::expr`, `hier`, `proc_comb`, `proc_ff`, `proc_loop`, `subprog`, `iface`, `stream`, `array`, `init`, `tristate` and `cells`. A module lists only the kinds it maps, as `Supported` rows, or as `Ignored` rows for a kind that is read and dropped. The rules of the union:

- A kind of the inventory in no list is refused with `EQV0101`. The message names the enum and the value. This includes every system subroutine that no module lists.
- A kind that is not in the inventory is `EQV0102`: the input comes from another slang, or the inventory is out of date.
- An entry of a list that is not in the inventory, that is neither `Supported` nor `Ignored`, or that is in two lists fails a test.

`sc_equiv_rtl::support(enum, value)` gives the support of the kind, `Some(Error)` for a refused kind, or `None` for a kind not in the inventory, and `check(enum, value)` gives the diagnostic.

## The reader

`sc_equiv_rtl::json::read` reads the file that the `--ast-json` mode of the slang worker writes (see `slang-settings`): slang's own serializer output with source information and detailed types, object addresses renumbered. It never reads the exchange of the synthesis frontend. The result is an arena of nodes (`ast::Ast`) in the order of first appearance, and the notes of the refusals.

- A node is an object with a `kind`. A node with an `addr` is a symbol (`SymbolKind`); another node is read in the first of `StatementKind`, `ExpressionKind`, `TimingControlKind`, `PatternKind`, `ConstraintKind`, `AssertionExprKind`, `BinsSelectExprKind`, `ProdKind` and `SymbolKind` that has the value. A value that two enums have (`Conditional`, `Case`) is read as the first one; a mapping rule walks the children of a parent it supports only, so the context of a node under a refused parent is never used. A symbol or type that slang writes again (a type is written in full at each use) is one node.
- Every kind is looked up with `support`. A kind that is not in the inventory is `EQV0102`. A kind the mapping refuses is read into the arena and marked `refused`; the reader reports each such kind once as an `EQV0108` note (first position and count), and each ignored kind as an `EQV0109` note. The reader raises no `EQV0101`: a mapping rule reads a child only through `Ast::node` or `Ast::child`, which refuse a refused node with `EQV0101`, so the design is refused only if a rule reaches such a node. `Ast::inspect` reads any node and is for tests and dumps. `Root`, `CompilationUnit`, `Instance`, `InstanceBody` and `Definition` are the structural kinds of the reader (`json::SUPPORTED`).
- A link (`"<address> <name>"` in one of the link members the worker renumbers) points at the node with that address. The address is private to the reader and is never ordered, compared or printed; the only way to follow a link is `Ast::target`, which raises `EQV0105` when the file does not hold the symbol, and the printed name is for messages only. The members `internalSymbol`, `definition` and `body` are strict: for every node that the walk from the root and the `definitions` reaches without passing a member `connections`, such a link must resolve, or the file is `EQV0105`. Slang writes the body of identical instances once, so the ports inside the `connections` of a second instance link into a body the file does not hold; a node met under `connections` first and elsewhere later is reached by the walk and checked. All other links (`defaultNetType`, `symbol`, `ifaceInstance`, `modport`, the types) can name a symbol slang does not write, such as the built-in net type `wire` or the variable of a generate loop; they stay unresolved, `Ast::unwritten_links` lists them, and `Ast::target` fails for them.
- A `value` or `constant` member must be a constant in the form slang prints: a decimal integer, a based literal whose digits belong to its base (`4'b10x1`), `'0`/`'1`/`'x`/`'z`, a real, a time, a quoted string, `null` or `$`. Anything else is `EQV0107`; the reader never guesses a value.
- Text that is not JSON, has a key repeated in one object, has a top-level member other than `design` and `definitions`, lacks one of them, has a position with some members missing, a node without `kind`, or one address that names two different nodes (kind, name or position differ) is `EQV0104`. Nesting above 8192 levels of brackets and braces is `EQV0106`, and so is nesting of lists and plain objects above 64 inside one node (a node is an arena entry, so these are the only nesting a value has: dump, clone, compare and drop cannot overflow a small stack). `EQV0110` is a thread that cannot be started. A count read from the file never sizes an allocation.
- `Ast::canonical_dump` is the deterministic text of the arena without any address; two runs of the worker on one bundle, and one JSON with every address changed, give the same dump.

Cost, for a file of `n` bytes: a linear pre-scan of the raw bytes counts the nesting outside strings and refuses a depth above the cap before the parser sees the text; the parser (`serde_json` with its recursion limit off) then runs on a thread (the input is copied once for it) whose stack holds the cap, so no input overflows the stack. The value tree and the arena are built in `O(n)`; links are resolved in one pass through a hash map from address to node (looked up, never iterated). Nothing is quadratic. The choice against `serde_stacker` is that the cap is a refusal with a code and the thread stack is address space that the system commits only as far as the file nests.

### Fixtures and controls

The cases are `crates/sc-equiv-rtl/tests/rtl/read_*.sv`, written from the IEEE text, and `tests/ast/*.json` is what the worker wrote for them. `cargo xtask equiv record` writes the files, and `cargo xtask equiv check` runs the worker again and compares the canonical dump of the fresh run with the dump of each stored file (not the bytes). `cargo xtask equiv control` runs the plain slang driver with the flags of `slang-settings` and the worker on the cases of the frontend and of the reader, reads both outputs with this reader and requires equal dumps. `cargo xtask equiv measure` measures the worker and the reader. All four need `nix develop .#synth`.

### Size and speed

`cargo xtask equiv measure` builds the bundle of a manifest design through the frontend (default options), runs the worker in `--ast-json` mode and the reader, each in a fresh process, and prints the bytes of the sources and headers in the bundle, the bytes of the JSON, the wall time and peak resident set of each. The gate for `ibex-small` (proposed, for a 16-core host) is: JSON at most 20 times the source bytes, and worker plus reader under 30 s.

Measured on a shared host (release build of `xtask`, 1-minute load average 130 before and after, the worker and reader unpinned):

| Design | Source bytes | JSON bytes | JSON over sources | Worker | Worker peak | Reader | Reader peak | Nodes |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `ibex-small` | 1,022,746 | 49,901,551 | 48.8 | 0.88 s | 185 MiB | 0.52 s | 217 MiB | 49,317 |
| `cdc-fifo-gray` | 42,054 | 779,711 | 18.5 | 0.16 s | 33 MiB | 0.01 s | 39 MiB | 924 |

The time part of the gate holds by a wide margin (1.4 s against 30 s). The size part fails for `ibex-small`: the JSON is 48.8 times the sources, against 20. The serializer writes every type in full at each use and every expression with its type and position, so the size follows the number of nodes, not the source bytes.

## Expressions

`map::expr::map_expr` maps one slang expression to a signal of the model module that an `ExprCtx` holds (the AST, the module under construction and the signal of each symbol). It reads children only through `Ast::node` and `Ast::child`. The rules follow IEEE 1800-2023 [@ieee1800-2023].

- Sizes and signs come from the resolved types (clauses 11.6 to 11.8, pp. 299 to 303). slang has already propagated the type of an expression into its context-determined operands as `Conversion` nodes, so each operator sees operands of the width its op needs; the mapping checks this and refuses a mismatch instead of repairing it. A type is read from the serialized type nodes: scalar, predefined integer, packed array, enum, alias, packed struct and union. A real, string, queue, dynamic or associative array, tagged union or a vector above 1048576 bits is `EQV0111`.
- A conversion that widens is an extension. When the operand and the target differ in sign, the sign of the extension depends on how slang made the conversion, and the JSON does not carry `ConversionKind`. A conversion with the source range of its operand is a propagated or implicit one and extends by the sign of the target (11.8.2, p. 303); a conversion with a larger range is a cast and extends by the sign of the operand (6.24.1, p. 139; 11.8.3, p. 303). Without source ranges the mapping refuses the case.
- Constants are read from the form slang prints (`map::constant`): binary with x and z digits, bare signed 32-bit decimals, sized decimal, octal and hexadecimal for known values. The parser is strict (`EQV0107`): the size must equal the width of the type, the sign must match, `?` and `_` are refused, a minus is accepted only before a signed decimal, and no allocation follows a printed size before it is checked against the cap.
- x bits are kept as the gold x. A z bit is kept as well and is never turned into x: an operator that reads it is refused by the model with `EQV0311`.
- A conversion from a four-state to a two-state type turns x and z into 0 (6.11.2, p. 110). A constant is converted exactly from slang's value. Another value passes through only if its cone cannot hold an x; the model has no operator that turns an x into 0, so a value built with an x constant, a division or remainder, a dynamic part select, or a signal the caller marked possibly x is `EQV0114`.
- `?:` with a known constant condition maps the live arm only (11.4.11, p. 285); an x condition keeps both arms in a mux, whose merge is the model rule of Table 11-20. A condition wider than one bit is reduced with a reduction or, true if any bit is 1.
- Replication with a count of zero is an empty operand of the concatenation (11.4.12.1, p. 287). `===` and `!==` map as `==` and `!=`. `==?` and `!=?` need a constant right operand; its x and z bits are the wildcards. `->` is `!a || b`, `<->` is `!a == !b`. `**`, increment operators and `inside` are refused.
- Selects (11.5.1, p. 295): a constant index or bound is a slice, x where the part lies outside the vector; a dynamic index is a dynamic slice whose offset is computed wide enough that a negative offset reads as outside the value, so it gives x. Elements of a packed array, bounds that do not start at 0 and ascending ranges are handled by the declared range. Members of a packed struct or union are slices at the field offset; the sign of a packed aggregate is not serialized and is read as unsigned.
- `$countones` is a balanced adder tree over the bits, `$onehot0` is `(a & (a - 1)) == 0` and `$onehot` adds `|a`. IEEE 1800-2023 20.9 (p. 634) counts only 1 bits and ignores x and z; the model has no operator that skips an x, so any x bit gives x (a named deviation, never less x than the standard). `$signed` and `$unsigned` keep the bits.
- The AST JSON does not say whether a predefined integer type (`byte`, `shortint`, `int`, `longint`, `integer`, `time`) is `unsigned`. The mapping reads the default sign of 6.11.3 (p. 110) and raises the note `EQV0117` once per context.
- Streaming concatenations and selects of unpacked arrays are dispatched to `map::stream` and `map::array`, which refuse them with `EQV0101`.

Cost: one node and one signal per expression node. `$countones` over `w` bits adds `w - 1` adders. A dynamic select with a non-trivial offset adds an add and, for elements wider than one bit, a multiply of `max(index width, 24) + 22` bits. The recursion depth is the nesting of the expression, at most 4096; run the mapping on a thread with a stack of at least 64 MiB.

The cases are `tests/rtl/expr_*.sv`; `tests/map_expr.rs` maps the right side of every continuous assignment, evaluates the nodes on concrete inputs and checks the model with `verify`.
