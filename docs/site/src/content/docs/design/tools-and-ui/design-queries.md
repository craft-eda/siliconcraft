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

A name is the full name of the netlist: for an object of the top module the name as stored (a flat design stores `a/b/c` as one name), for an object inside an instance of a module the path of instance names from the top module and then the local name, one name for every path that reaches the module. A pin is `instance/pin` and a bus bit is `name[bit]`. A reference is the kind in front of the name: `inst:`, `net:`, `pin:`, `port:`, `module:`. The names in an answer of `design.object` are full names too: the name the reference gave, or, for an object asked by row, the canonical path (the first path in byte order) and its name; the children of an instance are the full name of the instance, a `/` and the local name, so every reference in an answer resolves.

## The name index

One index per view answers every question about a name: an `fst::Map` from the key (a kind byte and the full name) to the kind and the row. It is built once, by the first query that needs a name, and handed to the commands through `Env::object_index`; a session keeps the index of the last snapshot it read (keyed by the database and the epoch), so a script that asks a thousand references builds it once. A reference is one `get`, so no lookup costs in proportion to the design, and no name is ambiguous in a hierarchical design (two modules with an instance of the same local name have different paths). A stored name that equals the path of another object is the one ambiguous case: the value of that key says so and the objects are in a side table. A lookup of the whole name is an error (`APP1418`); a pattern, a count and a fuzzy search list each of the objects.

The paths are made for the modules the top module reaches, in the order of the module instances (Kahn's order over the reachable modules), so a module that an unused module also instantiates still has names below it. The index also holds the list of the live instances of each module (four bytes per instance), which `design.object` reads for `children`, so a page of children costs the page and not the instance table. The index refuses a design with more than 134 million names, a module with more than a million paths or a chunk of rows with more than 4 GiB of name bytes (`APP1419`).

`design.find` walks the index with one function whose inputs are an automaton, the work budget and a sink, for every mode: no pattern (every key of the kinds) or a name with wildcards (the glob pattern compiled to a DFA by `regex-automata` and run as an `fst::Automaton`). A name without a wildcard is one `get`. A literal prefix prunes the walk to the key ranges and keys under it. A pattern that starts with `*` keeps every branch alive and walks the whole index, like a wildcard query of a term dictionary in Lucene; it is a scan, bounded by the work budget (`work`, or the bound of the server), which stops it with `APP1417`. The DFA of a pattern is limited to 16 MiB; a pattern that needs more (`*a` followed by many `?`) is refused with `APP1415` before it is built.

### Parallel walks

The build records every 16384th key, so a kind is a list of key ranges of about equal size (135 ranges on the CVA6 checkpoint). The walks run per range in parallel, each with its own automaton state, its own sink and a fixed share of the budget (the budget over the number of ranges of the request); a range that is walked to its end visits the same keys at any thread count, so a budget that is exceeded is exceeded at any thread count and the answer does not depend on it.

- A page walks batches of 1, 2, 4, ... up to 64 ranges, takes the hits of a batch in key order and stops when the page is full. A selective prefix is one range; a pattern with few hits walks on in growing batches. Memory is at most 64 ranges times `limit + 1` hits.
- A count sums the counts of the ranges.
- A fuzzy search keeps the best `limit` matches per range in a bounded heap and merges the heaps by (score, key), a total order, so the set does not depend on the order of the merge. Memory is `limit` candidates per live task.

The serial parts are the ones an FST and the tree need: the build streams the sorted keys into the FST builder (one pass, it shares suffixes as it goes), the paths and the list of children are one pass over the modules and the instance table. They are small next to the key generation and sort only while the keys are few; on the CVA6 checkpoint the FST pass is most of the build (see the measurements), which is the price of an FST that is a few MiB instead of 139 MB of keys.

### Fuzzy search

`match: "fuzzy"` reads `name` as typed text for a search box: its characters in order anywhere in the full name (a space is a character), ignoring case unless the text has an upper-case letter (smart case, as in fzf). It is a mode of `design.find`, not a command: the walk is the same function, with a case-insensitive subsequence automaton (a DFA from `regex-automata`; the `Subsequence` automaton of `fst` is case sensitive) and a different sink. Order is score descending, then name. A fuzzy answer has no cursor and no count; it returns the top `limit`, each with its `score` and the `positions` of the matched characters, in characters (for highlighting), and `cut` says that the work budget stopped a walk, so a better match may be missing. The walk is bounded by `work` like a glob that starts with `*`, because a subsequence automaton keeps every branch alive until the characters are found.

The scorer is `nucleo-matcher`, the matcher of the Helix editor: fzf-style scores that prefer matches at the start of a word and after a `/`, with match positions; one atom, with no accent folding, so the scorer and the automaton accept the same names. Its licence is MPL-2.0, a weak copyleft licence per file; the crate is used as it is, as a dependency, and is a per-crate exception in `deny.toml` pinned to its version, not part of the allow list. The alternatives were `fuzzy-matcher` (the skim algorithm, MIT, not maintained for years) and `frizbee` (a SIMD matcher aimed at typos, a smaller user base); `nucleo-matcher` is the maintained one with the scoring users know from fzf.

### Choice of `regex-automata`

A glob and a fuzzy text become regular expressions, and a DFA runs as an `fst::Automaton` byte by byte. A dense DFA is used because a step is one table lookup and the automaton of a name pattern is small; its size is capped (16 MiB) so a crafted pattern cannot exhaust memory. A lazy DFA (`regex_automata::hybrid`) builds states on demand and would take patterns that outgrow the dense build, but it needs a cache per task and the cache can grow while it searches.

### Choice of `fst`

The `fst` crate (BurntSushi; the term dictionary of tantivy and Lucene-style engines) is used because it is the established structure for a sorted set of strings with ranges, prefix pruning and automaton search, it is small, it has no dependencies, and its licence (MIT or Unlicense) passes `cargo deny`. Its last release is 0.4.7 (2022); the format is stable and tantivy depends on it.

| Alternative | Why not |
| --- | --- |
| SQLite or DuckDB | The names would be copied into tables, and `LIKE '%x%'` still scans every row. |
| tantivy | Tokenised full text with scoring and segments; far more than a dictionary of names. |
| A hash map of names | One lookup only: no order, no prefix, no pattern. |

## Bounds and order

- The order of `design.find` is by kind (module, instance, net, pin, port) and then by full name in byte order, the order of the index; a fuzzy answer is best match first. A cursor is the reference of the last item returned: the next page starts after it, so it stays valid while the design does not change. Objects that share a name are listed together and a page does not split them.
- A page has at most 1000 rows. `design.find` has a work budget in keys and transitions visited, shared out to the key ranges of the request; a walk that needs more stops with `APP1417` (a fuzzy search answers what it has and sets `cut`). The server sets its bounds in `Env::query_limits` and the command refuses a request above them.
- The output does not depend on the thread count (a test runs the same requests at 1, 2 and 7 threads). Memory: a page is at most 64 ranges times its rows, a fuzzy search `limit` candidates per live task, a count nothing.
- The net index (the rows of each net) is built once per view and handed to the commands through `Env::net_index`; a session keeps it for the snapshot it read, like the name index.
- The answer of the route is capped at 4 MiB; a page of long names can reach it, and the route then answers 413 and says to ask for fewer items.

## Measurements

Input: the routed CVA6 checkpoint (sky130, 2,200,813 names: 1,237,367 pins and the instances, nets and ports; 138.8 MB of key bytes), a 28 core machine with a load average of 21 to 23 while the numbers were taken (other jobs ran), release build, requests over the unix socket of `sc serve` by curl, median of 5 to 20 requests; the run at 1 thread is `RAYON_NUM_THREADS=1`, back to back with the run at 16.

| | 1 thread | 16 threads |
| --- | --- | --- |
| Index build, first request | 0.77 s | 0.41 s |
| paths, count, keys, sort, FST (ms) | 2, 32, 128, 273, 307 | 2, 4, 28, 74, 287 |
| Peak RSS of the process | 823 MB (510 MB before) | 823 MB (511 MB before) |
| Exact hit, exact miss, prefix `ex_stage_i/*` (100 items) | 2.5 ms each, the cost of the request | same |
| `*lsu*`, first 100 items | 11.7 ms | 4.6 ms |
| `*lsu*`, count (255,303) | 69 ms | 9.0 ms |
| Count of all pins (1,237,367) | 45 ms | 9.5 ms |
| Fuzzy `ls`, 20 best | 299 ms | 44 ms |
| Fuzzy `lsu_`, 20 best | 402 ms | 54 ms |
| Fuzzy `lsu_stor`, 20 best | 237 ms | 37 ms |

The FST is 4,373,562 bytes (4.2 MiB) for 138.8 MB of keys, with 134 split keys. The build peaks 313 MB above the resident set before it; 96 MB (1 thread) to 215 MB (16 threads) stay resident after it, the allocator's release being what differs.

Parallel efficiency, the speedup over the threads (CPU time over wall time times threads was 0.27 to 0.58 at 16 threads and 0.85 to 0.98 at 1 thread): count of all pins 0.30, `*lsu*` count 0.48, the three fuzzy searches 0.40 to 0.46, the build 0.12. The load of the machine held the 16 threads to about 6 free cores, so these are lower bounds. The build is serial in the FST pass, 287 of 395 ms (73 percent of the wall time with one thread busy at 16 threads); the walks have no serial part but the merge of heaps and the page. A typed character of a search box costs 40 to 55 ms on this design.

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
- Patterns that outgrow the dense DFA, or a cache that fits per task: the lazy DFA of `regex-automata` (`hybrid`).
- A design above the limits of the index (134 million names): a split of the index per module or region instead of one FST.
- The FST pass of the build, if it dominates a design far above CVA6: one FST per range of keys, built in parallel, with a walk over the list of them; it gives up the sharing of suffixes between ranges.
- A refusal of the MPL-2.0 exception, or a scorer that is better on names: another scorer behind the same sink; the automaton does not change.
- A newer `fst`: it has had no release since 2022; its format is stable and tantivy depends on it.
