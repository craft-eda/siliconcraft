---
title: Design queries
description: One engine to select objects and describe them, shared by the command line, flows and the viewer.
---

## Decision

The design is asked two things, by two commands, and nothing else asks the design.

- **Select**: `design.find` answers which objects. It takes one kind or a list, an SDC name pattern, a cursor and a page size, and it can count instead of list. It returns kind, row, name and typed reference.
- **Describe**: `design.object` answers what one object is. It takes a typed reference (or a kind and a row, or nothing for the top module), always gives the base properties and the fields of the kind, and adds the parts named in `include`: `connections`, `pins`, `children`, `shapes` (with `within`).

Analyses keep their own commands, extended with flags: `timing.summary`, `timing.paths`, `cts.report` (`tree`, `subtree`, `histogram_bins`) and `timing.clock_latency` (`pins`, `network`). Changes of the design are mutation commands, one transaction each, with undo. The command line, flows and the viewer use the same commands: the viewer sends them over `POST /v1/{cid}/cmd/{name}` and shows what comes back, so there is no second entry point and no query logic in the client.

## Object model

The kinds are `module`, `instance`, `net`, `pin` and `port`. Each has a fixed table of fields, defined once in `sc_cmd_view::inspect::model`; the [field reference](/reference/design-fields/) is generated from it, and a test checks that every field the code gives is in the table.

A name is the full name of the netlist: for an object of the top module the name as stored (a flat design stores `a/b/c` as one name), for an object inside an instance of a module the path of instance names from the top module and then the local name, one name for every path that reaches the module. A pin is `instance/pin` and a bus bit is `name[bit]`. A reference is the kind in front of the name: `inst:`, `net:`, `pin:`, `port:`, `module:`. The names in an answer of `design.object` are full names too: the name the reference gave, or, for an object asked by row, the canonical path (the first path in byte order) and its name; the children of an instance are the full name of the instance, a `/` and the local name, so every reference in an answer resolves.

## The name index

One index per view answers every question about a name: an `fst::Map` from the key (a kind byte and the full name) to the kind and the row. It is built once, by the first query that needs a name, and handed to the commands through `Env::provided` (by type); a session keeps the index of the last snapshot it read (keyed by the database and the epoch), so a script that asks a thousand references builds it once. A reference is one `get`, so no lookup costs in proportion to the design, and no name is ambiguous in a hierarchical design (two modules with an instance of the same local name have different paths). A stored name that equals the path of another object is the one ambiguous case: the value of that key says so and the objects are in a side table. A lookup of the whole name is an error (`APP1418`); a pattern, a count and a fuzzy search list each of the objects.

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

The scorer is `nucleo-matcher`, the matcher of the Helix editor: fzf-style scores that prefer matches at the start of a word and after a `/`, with match positions; one atom, with no accent folding, so the scorer and the automaton accept the same names. Its licence is MPL-2.0, a weak copyleft licence per file; the crate is used as it is, as a dependency, and is a per-crate exception in `deny.toml` pinned to its version, not part of the allow list. The alternatives were `fuzzy-matcher` (the skim algorithm, MIT, not maintained for years) and `frizbee` (a SIMD matcher aimed at typos, a smaller user base); `nucleo-matcher` is the maintained one with the scoring users know from fzf. The atom and its configuration are `craft_core::fuzzy`, the one fuzzy matcher of names: the filter of the hierarchy browser and the Layers filter of the workstation call the same function.

### Choice of `regex-automata`

A glob and a fuzzy text become regular expressions, and a DFA runs as an `fst::Automaton` byte by byte. A dense DFA is used because a step is one table lookup and the automaton of a name pattern is small; its size is capped (16 MiB) so a crafted pattern cannot exhaust memory. A lazy DFA (`regex_automata::hybrid`) builds states on demand and would take patterns that outgrow the dense build, but it needs a cache per task and the cache can grow while it searches.

### Choice of `fst`

The `fst` crate (BurntSushi; the term dictionary of tantivy and Lucene-style engines) is used because it is the established structure for a sorted set of strings with ranges, prefix pruning and automaton search, it is small, it has no dependencies, and its licence (MIT or Unlicense) passes `cargo deny`. Its last release is 0.4.7 (2022); the format is stable and tantivy depends on it.

| Alternative | Why not |
| --- | --- |
| SQLite or DuckDB | The names would be copied into tables, and `LIKE '%x%'` still scans every row. |
| tantivy | Tokenised full text with scoring and segments; far more than a dictionary of names. |
| A hash map of names | One lookup only: no order, no prefix, no pattern. |

## Clock tree nodes

A node of a clock tree has no name of its own and its place is in a tree of the clock tree record, so it is not in the name index. It is the second source of the one walk of `design.find`: the kind `ctree_node`, listed with `under` set to a tree (`ctree:<tree>`), in the order of the record (breadth-first from the root, a parent before its children, the children of a node in the order of their pins). The nodes of a tree are one run of that order, so a page is a slice of it and costs the page, whatever the size of the tree; the cursor is the reference of the last node, and the same sinks, page logic, budget, item format and codes serve it. A request is either name kinds or `ctree_node`: the two orders cannot share one cursor. `under` is one generic parameter, a typed reference of the container: `ctree:<tree>` today, and a module as one more kind of reference when the hierarchy is a scope, not a second parameter. The nodes of a clock-gating cell also have the fields `enable_pin`, `enable_net`, `test_pin` and `test_net`, taken from the Liberty attributes of the cell. `fields` adds named fields of the kind to each item, so a page of a table (columns of the field reference: role, pin, cell, place, level, wire, detour, children) is one request.

A node is the reference `ctree:<tree>/<node>`, and `ctree:<tree>` is its root. `design.object` gives its fields and, with `children`, the nodes below it (a page, each with its fields) and, with `path`, the nodes from the root to it (bounded by the depth of the tree). A node's level is a walk up the parents, so a page costs its rows times the depth.

The arrivals are not in these answers and `design.find` stays without a timer. They come from `timing.clock_latency` for the pins of a page: `pins` is a list of flat names (a single string is an error: the old `pin` is renamed), and `network` adds the clock merged over the clocks at each pin of the clock network, buffers and inverters included. A served view refuses more than 1000 pins, a list or the whole network, with `TIM0728`. One function, `latency_at`, reads the timer for that command and for the latencies of `cts.report` on a served view, scoped or not; a session's `cts.report` reads the clock network timer. `cts.report` takes `tree` and `subtree` (a node of that tree): the figures, the latency, the histogram and the worst sinks count the nodes and sinks of the scope only, and on the served timer only the clock pins of that scope are read. `figures_only` gives the figures of the record without the timer, the latency, the Steiner wire and the histogram, so a list of the trees costs the nodes and not the clock network. `histogram_bins` (1 to 256) adds the distribution of the sink arrivals: counts per bin for the early and the late arrival and the rising and falling edge at the pin, on one axis from the smallest early to the largest late arrival (so a viewer switches arrays, not requests). The worst sink of each kind and the skew per edge are those of the global skew of the same sinks (`Timer::global_skew`), the figure `latency` gives per clock, so the two cannot differ; the counts are one reduction over fixed chunks of the sinks, so the result does not depend on the thread count.

On ideal clocks (a clock that is not propagated at the sinks of a tree) the latency of every sink is the constant of the constraints, so the histogram is left out and the tree has a `reason` with the code and the message of the note `CTR0310`; `timing.clock_latency` says the same with `TIM0729`. A viewer shows that reason in place of the arrivals and takes the clock mode from `latency[].propagated`, never from a literal.

The figures of a tree are computed by depth: the record is breadth-first, so the nodes of one depth are one run of it, and a subtree is the same list of runs (`depth_ranges`, a walk of the depths). The level and the path of a node are filled one depth at a time, the units of 1024 nodes of a depth in parallel, each node reading its parent in the depth before, and the counts and the extremes are a reduction over fixed units, so the figures do not depend on the thread count. The serial parts are the loop over the depths (about 20) and the copy of a unit's values into its depth. The Steiner wire and the latency passes are split into the same units. The clock tree debugger asks for a cut of a tree instead of its nodes (see [the clock tree debugger](/design/tools-and-ui/clock-tree-debugger/)): `cts.report` with `cut` gives the visible nodes with the aggregates of the subtrees below them, with the box of each, and a report with `subtree` gives the nodes of the subtree as `runs` of node numbers, one for each depth.

## Markers of a rule check

A marker is a violation of the rule check of one scope (`route.check`); it is not in the design, so it is the third source of `design.find`: the kind `marker`, listed with `under` set to the check (`drc:<scope>`), with the same items, `fields`, pages, cursor and `count`. A marker is the reference `marker:<scope>/<n>`, the `n`-th violation of the check. Its filters are parameters of `design.find` that apply to `marker` only: `rule` (one short name of a rule kind or a list), `layer`, `owner` (a `net:` or `inst:` reference) and `within` (a half-open box in DBU: a marker is in when the centre of its rectangle is, the definition of the bins of the viewer). The order is that of the check (by layer, then rectangle, rule kind and owners), and with `within` by bin and then by marker, so a box resumes bin by bin. Each filter is read from an index of the model of the check (see [DRC markers](/design/tools-and-ui/drc-markers/)): a page resumes after its cursor and costs the page, a count by rule and layer is binary searches and a count of a box the totals of its bins; a filter that is tested marker by marker looks at no more markers than the work budget (`work`) and past it answers `cut` (a page then ends at the last marker looked at, and a count is a lower bound). With `count`, `after` counts the markers after that one, so a viewer finds the place of a marker in a filtered list. The fields of a marker are its rule kind by short name (`rule`) and as a viewer names it (`title`), its code, the layer, the rectangle and what was measured with the required value; `owners` in `fields` gives the list `owners` of the item, each owner with its kind, its reference when it is a net or an instance, and its name. `design.object` of a marker gives its rectangle, its fields and its `owners`. A served view reads the check of its job `drc:<scope>` and answers `APP1422` until it is ready; a session checks the design for the call.

## Hierarchy nodes

A node of the recorded hierarchy (the instance tree of `design.flatten`) is the fourth source: the kind `hier_node`, the reference `hier:<node>` (the row of the tree, depth first, 0 for the top). `design.object` gives its fields (name, module, path, depth, parent, children, cells, macros, area, share, the area of the state cells, the other cells and the buffers, box, utilisation, the hue it shows and the node that sets it, the levels of the hierarchy), with `include` `children` a page of its children in `sort` order (`area`, the largest first, the default, or `name` with digit runs as numbers) from the rank `after` (at most 50 rows a page), and with `include` `path` the nodes from the top. `design.find` lists nodes in tree order, or with a glob over the instance and the module name (the case ignored, `craft_core::names::glob`) the first matches of each parent in tree order each preceded by the ancestors missing from the page, flagged `matched` false; a parent with more matches carries their number (`more`), `under` and `after` continue the matches of one parent, and `count` gives all matches; `owner` (`inst:<flat name>` or the row of the cell) lists the nodes from the top to the scope of a cell. The index (see [the hierarchy browser](/design/tools-and-ui/hierarchy-browser/)) is built once per content id, so a page costs the page. A design that was not flattened answers `APP1423` and a record that is not a tree `APP1424`. `timing.slack` takes `scope` with such a reference and gives the worst slack and the failing and timed endpoints of the subtree for setup and hold.

## Bounds and order

- The order of `design.find` is by kind (module, instance, net, pin, port) and then by full name in byte order, the order of the index; a fuzzy answer is best match first. A cursor is the reference of the last item returned: the next page starts after it, so it stays valid while the design does not change. Objects that share a name are listed together and a page does not split them.
- A page has at most 1000 rows. `design.find` has a work budget in keys and transitions visited, shared out to the key ranges of the request; a walk that needs more stops with `APP1417` (a fuzzy search answers what it has and sets `cut`). The server sets its bounds in `Env::query_limits` and the command refuses a request above them.
- The output does not depend on the thread count (a test runs the same requests at 1, 2 and 7 threads). Memory: a page is at most 64 ranges times its rows, a fuzzy search `limit` candidates per live task, a count nothing.
- The net index (the rows of each net) is built once per view and handed to the commands through `Env::provided` (by type); a session keeps it for the snapshot it read, like the name index.
- The answer of the route is capped at 4 MiB; a page of long names can reach it, and the route then answers 413 and says to ask for fewer items.

## Measurements

Input: the routed CVA6 checkpoint (sky130, 2,200,813 names: 1,237,367 pins and the instances, nets and ports; 138.8 MB of key bytes), a 28 core machine with a load average of 21 to 23 while the numbers were taken (other jobs ran), release build, requests over the unix socket of `siliconcraft serve` by curl, median of 5 to 20 requests; the run at 1 thread is `RAYON_NUM_THREADS=1`, back to back with the run at 16.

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

Clock tree, routed CVA6 checkpoint (one tree: 29,258 sinks, 4,606 buffers, 21 levels), the same machine (a load average of 16 to 18 on 28 cores, other jobs running), `siliconcraft serve --set timing.clocks=propagated`, the served timer built once (6 s at 16 threads, 28 s at 1 thread, the process at 1.11 GB and 1.09 GB after it, 0.51 GB before), requests as above; the floor of a request over the socket with curl is 4 to 6 ms:

| | 1 thread | 16 threads |
| --- | --- | --- |
| `cts.report` with `figures_only` (the list of trees) | 5.2 ms | 9.9 ms |
| `cts.report` of the tree, without and with the 48-bin histogram | 58 and 57 ms | 27 and 29 ms |
| `cts.report` of the subtree of node 1, with histogram | 57 ms | 26 ms |
| `design.find` page of 1000 nodes with 9 fields (398 KB) | 13.6 ms | 25.5 ms |
| `design.find` page of 100 nodes, count of the tree | 4.5 and 6.3 ms | 8.3 and 10.5 ms |
| `timing.clock_latency` of 1000 pins with `network` (294 KB) | 11.8 ms | 15.5 ms |

The tree list costs the request and no more (5 ms at one thread, which is the floor): the figures pass is parallel by depth and the list does not read the timer. The report of the tree is 2.1 times faster at 16 threads (CPU over wall time times threads 0.86 to 0.92 at 1 thread and 0.23 at 16, an efficiency of 0.13): the 16 threads shared the machine with other jobs (the load average was above 16), and what stays serial is small: the request itself (about 5 ms), the lease of the timer and the loops over the depths, the trees and the clocks; the match of the sinks with the timer is a parallel map over units of 1024 pins. The numbers are those of a loaded machine and were not repeated. The requests that return a page do not use the threads (a page is a slice of the record) and are slower at 16 threads only because the machine was loaded then. The reply of `timing.clock_latency` for all clock pins of this tree is above the 4 MiB cap of the route (413), and a served view refuses `network` without `pins` above 1000 pins, so a viewer asks per page.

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
- A scope other than a tree for `under` (a module, a region): one more kind of reference, a prefix range of the name index for the name kinds.
- Patterns that outgrow the dense DFA, or a cache that fits per task: the lazy DFA of `regex-automata` (`hybrid`).
- A design above the limits of the index (134 million names): a split of the index per module or region instead of one FST.
- The FST pass of the build, if it dominates a design far above CVA6: one FST per range of keys, built in parallel, with a walk over the list of them; it gives up the sharing of suffixes between ranges.
- A refusal of the MPL-2.0 exception, or a scorer that is better on names: another scorer behind the same sink; the automaton does not change.
- A newer `fst`: it has had no release since 2022; its format is stable and tantivy depends on it.
