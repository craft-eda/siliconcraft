---
title: Design queries
description: One engine to select objects and describe them, shared by the command line, flows and the viewer.
---

## Decision

The design is asked two things, by two commands, and nothing else asks the design.

- **Select**: `design.find` answers which objects. It takes one kind or a list, an SDC name pattern, a cursor and a page size, and it can count instead of list. It returns kind, row, name and typed reference.
- **Describe**: `design.object` answers what one object is. It takes a typed reference (or a kind and a row, or nothing for the top module), always gives the base properties and the fields of the kind, and adds the parts named in `include`: `connections`, `pins`, `children`, `shapes` (with `within`).

Analyses keep their own commands, extended with flags: `timing.summary`, `timing.paths`, `cts.report`. Changes of the design are mutation commands, one transaction each, with undo. The command line, flows and the viewer use the same commands: the viewer sends them over `POST /v1/{cid}/cmd/{name}` and shows what comes back, so there is no second entry point and no query logic in the client.

## Object model

The kinds are `module`, `instance`, `net`, `pin` and `port`. Each has a fixed table of fields, defined once in `sc_app::inspect::model`; the [field reference](/reference/design-fields/) is generated from it, and a test checks that every field the code gives is in the table.

A name is the full name of the netlist: for an object of the top module the name as stored (a flat design stores `a/b/c` as one name), for an object inside an instance of a module the path of instance names from the top module and then the local name, one name for every path that reaches the module. A pin is `instance/pin` and a bus bit is `name[bit]`. A reference is the kind in front of the name: `inst:`, `net:`, `pin:`, `port:`, `module:`.

## The name index

One index per content id answers every question about a name: an `fst::Map` from the key (a kind byte and the full name) to the kind and the row. It is built once, by the first query that needs a name, and handed to the commands through `Env::object_index`; a session builds one for the call. A reference is one `get`, so no lookup costs in proportion to the design, and no name is ambiguous in a hierarchical design (two modules with an instance of the same local name have different paths). A stored name that equals the path of another object is the one ambiguous case; the value of that key says so and the lookup is an error (`APP1418`).

`design.find` walks the same index with one function whose inputs are an automaton, the work budget and a sink, for every mode: no pattern (every key of the kinds), a name without a wildcard (a `Str` automaton, one path), and a name with wildcards (the glob pattern compiled to a DFA by `regex-automata` and run as an `fst::Automaton`). A literal prefix prunes the walk to the keys under it. A pattern that starts with `*` keeps every branch alive and walks the whole index, like a wildcard query of a term dictionary in Lucene; it is a scan and it is bounded by the work budget (`work`, or the bound of the server), which stops it with `APP1417`.

The build makes the keys in parallel in chunks of rows, sorts them in parallel and streams them into the FST builder. The builder is serial by the design of an FST: it takes the sorted keys one after the other and shares their suffixes as it goes. While it runs the memory is the key bytes plus 24 bytes of entry per key; afterwards it is the FST alone.

### Choice of `fst`

The `fst` crate (BurntSushi; the term dictionary of tantivy and Lucene-style engines) is used because it is the established structure for a sorted set of strings with ranges, prefix pruning and automaton search, it is small, it has no dependencies, and its licence (MIT or Unlicense) passes `cargo deny`. Its last release is 0.4.7 (2022); the format is stable and tantivy depends on it.

| Alternative | Why not |
| --- | --- |
| SQLite or DuckDB | The names would be copied into tables, and `LIKE '%x%'` still scans every row. |
| tantivy | Tokenised full text with scoring and segments; far more than a dictionary of names. |
| A hash map of names | One lookup only: no order, no prefix, no pattern. |

## Bounds and order

- The order of `design.find` is by kind (module, instance, net, pin, port) and then by name in byte order, the order of the index. A cursor is the reference of the last item returned: the next page starts after it, so it stays valid while the design does not change.
- A page has at most 1000 rows. `design.find` has a work budget in keys and transitions visited; a walk that needs more stops with `APP1417`. The server sets its bounds in `Env::query_limits` and the command refuses a request above them.
- The walk of the index is serial (one traversal of the FST) and stops as soon as the page is full, so a page costs the keys up to its last match. The output does not depend on the thread count, and the memory of a page is the page.
- The net index (the rows of each net) is built once per view and handed to the commands through `Env::net_index`; a session builds one for the call.
- The answer of the route is capped at 4 MiB.

## Alternatives

| Alternative | Why not now |
| --- | --- |
| GraphQL (`async-graphql`) | Nested field selection is what `include` gives, with far less; it has no graph walks and it would be a second schema next to the command registry. |
| SQL (DataFusion) | The design would have to be copied into tables, which costs memory at millions of objects, and cones need recursive queries. |
| Datalog crates | The rules are fixed at compile time; the questions are ad hoc. |
| An embedded language (Starlark, Rhai, Lua) | A sandbox, operation and memory limits and a binding of every command are a project of their own, for questions that two commands with flags already answer. Starlark would be the first to evaluate: Python syntax, built for embedding, deterministic. |

## What would change it

- A client that needs nested field selection across several objects in one request: a generated GraphQL front over the field tables.
- Questions that flags cannot express, such as fanout cones with a stop condition or filters over several fields: a filter grammar and graph parameters on `design.find` (the engine is shaped for them; the parameters are optional), and if those still do not cover the questions, an embedded language with the commands as its functions.
- A name that must be unique in a hierarchical design: references by path instead of by flat name.
