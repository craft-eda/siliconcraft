---
title: Timing graph
---

## Decision

The timer builds one levelised pin graph from a `TimingSource`. The core never reads the database: it reads flat pins, nets and cells in the source's own ID order, so a source that is not a database (the test source, a Bit IR or a Word IR) feeds it the same way.

### The source

`TimingSource` has four methods:

- `input(lib, job)` gives `GraphInput`: pins (`SrcPinRec`: ID, kind, cell, pin number in the cell), nets (`SrcNet`: name key, driver, sinks in ascending ID order, constant) and cells (`SrcCell`: a library cell, or arcs the source gives itself as `ArcModel`). Pin IDs are strictly ascending. `SrcPin` is an opaque number to the core.
- `objects()` is an `ObjectIndex` for the constraint resolver: `find(kind, pattern, budget)` returns the objects of a `QueryKind` whose flat name matches a wildcard pattern, in index order, and charges every matching step to the budget (`TIM0107` when it runs out, naming the pattern). `kinds()` says which kinds the source answers; the Bit IR source answers ports and registers only. `name(obj)` is the name of an object, `all_names(obj)` every name it is found by (a joined net has one per member net), `port_kind(pin)` the direction of a port and `lib_cell(cell)` the library cell of a cell, for `all_inputs`, `all_outputs` and the pins of `all_registers`.
- `names()` gives `Names` for messages (a pin name and a net name).
- `location(pin)` gives the pin position in DBU, or `None` when it is not placed.

`tests/it/source_trait.rs` has a source of plain vectors with logical-effort arcs (`ArcModel::Line`) and builds a graph from it with no database table.

### The netlist source

`NetlistSource::new(&Snapshot)` flattens the design from `design.top`. A leaf instance is an instance of a library cell. The timer requires a uniquified design: a module with a second instance, or an instance inside it, is `TIM0101`, and the fix is `design.uniquify`. No top module is `TIM0102`. The walk and the net joining are `sc_db::hier`, the code that placement uses; the nets on the two sides of a module boundary are joined with a union-find whose root is the lowest net ID, so the joined net is named after its lowest-numbered member (with the path of its module) and the choice does not depend on the order the instances were read in.

Flat names join the levels with `/` (`u1/g/A` is pin `A` of instance `g` in instance `u1`; a bus bit is `name[3]`). A source pin is the `PinId` of a leaf pin, or the number of pin rows plus the `PortId` of a port of the top module, so pins are in ascending order. The pins of module instances are not pins of the source. A net that a module boundary joins is found by the flat name of every member net and listed once, under its own name (that of the lowest-numbered member). A register for `all_registers` is a flop or a latch; clock gates are not.

A pin whose name is not a signal pin of its cell is `TIM0106`. A net with two drivers that drive whatever else is on the net (cell outputs, input ports) is `TIM0104`. A bidirectional pin or port (`inout`) drives its net only when no such pin does, and then the one with the lowest ID drives and the others are sinks; otherwise every bidirectional pin is a sink. The timer has no model of tri-state buses and does not see contention between bidirectional drivers. A design with library cell instances and no library set is `TIM0108`. A net with sinks and no driver is one folded `TIM0105` note: its sinks are unconstrained startpoints. A net tied to a constant has no such note.

`location` is the instance position plus the centre of the pin shapes, with the orientation applied (`sc_core::geom::oriented2`, shared with placement) and rounded down; a port of the top module uses its placed I/O pin.

### Borrowed prepared construction

`SourceBuildPlan::inspect(&Snapshot, &Job)` borrows the exact snapshot and computes a fixed-size requested-allocation ledger without cloning shared backing or building collections. Consuming the plan admits its complete peak before flattening. `PreparedNetlist` retains that borrow, either private flattened arrays or a construction failure, and the caller's admission guard. It exposes bounds, actual retained capacities and borrowed success/failure status. It has no timing-source traits, lookup, input, location, refresh or extraction API. The ordinary `NetlistSource` owns its design and lazy caches and uses the same private `FlatNetlist` materializer for hierarchy and numbering.

The ledger uses raw table extents, including dead and unreachable rows. For M modules, I instances, N nets and P ports, H is all raw instance-name bytes plus I separators, and L is the largest raw module-name length. A reached hierarchy path visits each module once and uses at most H bytes. The plan checks the combined pin/port source-ID extent separately.

| Owner | Planned backing |
|---|---|
| Prefixes | M `Option<String>` headers and at most M*H text bytes |
| Source indices | `u32` capacities I, I, N, N, P, P |
| Hierarchy preparation | M `Vec<u32>` headers, I child indices and M `usize` child counts |
| DFS | M module IDs and one current-prefix copy of at most H bytes |
| Joined nets | N union parents and a fresh boundary map for at most P keys |
| Net numbering | N `u32` class-index scratch slots |
| Errors | H+L shared-module text and the complete largest diagnostic message |

Compiler-derived array layouts and checked arithmetic size every term. The conservative peak sums all terms simultaneously. Each prefix reserves its actual length once. A counted adjacency pass reserves each existing nested vector once and populates in instance order. Every growing write checks both its bound and reserved capacity. The union uses the existing minimum-ID root and path halving [@princeton-union-find]; no rank-balanced complexity bound is claimed. Fresh vector and map sizing uses the audited standard-library layouts [@rust-vec-layout] [@rust-rawvec-layout] [@hashbrown-017-layout]. Existing standard containers fit this factoring and require no new dependency.

Inspection, pre-admission cancellation, refusal, overflow and storage failures use fixed records. Engine errors use the ordinary TIM0101, TIM0102, TIM0108 and KRN0003 messages. A counting formatting pass and checked writer create one fallibly reserved final message; shared-module text remains charged while that message is made. Returned payload drops before its guard, including on unwind. A later capacity walk checks retained arrays and strings; it never authorizes earlier allocations.

On `aarch64-apple-darwin` with rustc 1.99.0, commit `b940084d7eb6a299eb4bfeb8e34901bc051e7ac4`, the owning allocation probe measured these complete constructor windows. Inputs and jobs were prepared outside each window. Construction, observation and destruction ran on one thread with the allocating test trace disabled. All windows were valid and ended with zero live bytes. Inspection separately requested zero heap bytes. The fixtures use long Unicode instance names, raw dead/unreachable rows, a broad child list and a first shared-module revisit at the deepest level.

| Fixture | Raw rows M/I/N/P/pins | H bytes | Peak bound | Measured peak | Returned backing |
|---|---|---|---|---|---|
| 24 levels, 2 leaf cells | 26/26/1/1/2 | 3340 | 98970 | 46495 | 42353 |
| 1 level, 700 leaf cells | 3/701/1/113/700 | 6328 | 51976 | 6738 | 6730 |
| 120 unused instance/port/net rows, half the instances and ports dead | 4/124/121/149/122 | 1500 | 19852 | 5354 | 3662 |
| 24 levels, late shared module | 26/28/1/15/2 | 3352 | 99930 | 49843 | 3443 |

The first three returned backings contain the prepared arrays and prefixes; the last contains only the complete TIM0101 message. An extension-bearing legacy `Design` clone separately requested 368 heap bytes for its map; equal shared-owner counts before and after a constructor alone do not prove absence of a temporary clone. The admitted path borrows its input, and its operation trace excludes the legacy clone stage. Isolated component windows detect missing prefix, adjacency, map-control and shared/final-error overlap terms without relying on the conservative global surplus. Underreserved nested adjacency gives a named capacity failure before growth. These are allocation-size observations on this target, with no deadline or thread-count timing claim.

The snapshot and all backing reachable through its borrow remain caller owned and are excluded from these new owned allocations. Admission callback storage, runtime state, thread stacks, allocator internals and OS memory follow the [accounting exclusions](/design/platform/snapshot-accounting/). This prepared owner supplies no persistent publication anchor or complete source or Timer certificate. The paired constructor below admits input separately. Lazy caches remain outside admission. Positive bounded view timing remains unavailable.

### Borrowed paired input construction

`InputBuildPlan::inspect(&PreparedNetlist, &Job)` borrows a successful prepared owner and its separate credit. It derives a private packed-library plan from that exact snapshot's live `LibSet`. It accepts no external packed object, count, digest or identity token. Cell counts cannot establish identity, and supplied library digests can be equal for different in-memory library bodies. Both the plan and `AdmittedInput` retain the receiver borrow, so the prepared arrays and their guard stay live. The paired owner exposes only status, bounds and actual retained capacities. It has no source traits, graph consumer, mutable access or extraction.

Inspection allocates and charges no work. A prepared failure propagates as the same borrowed diagnostic or fixed storage failure. A successful port-only source without a library set refuses with fixed `MissingLibrary`, meaning TIM0108 and `the design has no library set`; it does not substitute an empty library. Rendering any fixed planning error as owned text is a separate allocating caller operation.

For Q raw pin rows plus prepared top ports, R flat nets, C leaf cells and L loaded masters, the named input ledger is:

| Owner | Planned backing |
|---|---|
| Output | Q `SrcPinRec`, R `SrcNet`, C Lib-only `SrcCell` records |
| Nested sinks | At most Q `SrcPin` values across fresh per-net vectors; their headers are counted once in `SrcNet` |
| Sink preparation | R `usize` counts |
| Driver scratch | Q `(usize, SrcPin)` weak pairs, R second-driver options, R `u32` driver counts |
| Repeated sorts | Q touched-net indices, including repeated entries; weak iterator backing can overlap |
| Name lookup | One fresh L-entry master map, plus every loaded master's full pin-name map layout |
| Errors | Largest complete shared source or job message, with no owned formatting scratch |

The outer peak is the checked sum of every input term and the complete packed-constructor peak, including packing scratch. One callback admits it before any owned constructor allocation. Packing uses a private nested unit guard only after outer admission and keeps priority over source errors. The full outer credit stays until all packed arrays, notes, input vectors and surviving error text drop. A separate sink-capacity pass counts each attached reachable leaf pin and top port once without inspecting its direction or changing error order, then reserves each sink vector once. Name maps borrow pin-name strings, reserve once and preserve the first duplicate name and the `u16` index filter. All growing writes check inspected and reserved extents. Standard `Vec` and `HashMap` fit this existing serial algorithm; no additional collection or dependency is used [@rust-vec-layout] [@hashbrown-017-layout].

The legacy and admitted paths share the original serial input passes, IDs, lowest weak-driver choice, first raw constant, repeated touched sorts and exact messages. They charge raw pin-row work after leaf pins and flat-net work after cells. `Job::charge_checked` and the ordinary diagnostic-returning `charge` share one atomic saturating counter update; an over-budget charge still increments, while cancellation observed at entry does not. The admitted path reserves one final message fallibly for KRN0002, KRN0003, TIM0104, TIM0106 or the existing invariant text. `sort_unstable` uses no heap allocation [@rust-slice-sort]. Checks surround sorting and name lookup; there is no strict interruption stride inside a sort or long string hash.

On `aarch64-apple-darwin` with rustc 1.99.0, commit `b940084d7eb6a299eb4bfeb8e34901bc051e7ac4`, complete paired construction and destruction produced these requested-layout measurements. Every fixture has two flat nets, three pins per loaded master and one constant-table arc per master. The leaf input fanout, weak cell pins, optional strong driver, one disconnected live pin, one dead pin and two top ports determine Q and C. The late error adds one leaf with 3072 UTF-8 pin-name bytes and 3072 instance-name bytes. Snapshot, prepared backing, both job inputs and the source credit are outside each window. All windows are valid and end with zero live bytes; the outer credit observes zero remaining owned payload and the separate source credit still live.

| Fanout / weak / strong / masters / late error | Q / R / C / L | Combined peak bound | Measured peak | Returned backing |
|---|---|---|---|---|
| 0 / 0 / no / 1 / no | 4 / 2 / 1 / 1 | 3833 | 2833 | 2393 |
| 3 / 4 / no / 7 / no | 11 / 2 / 8 / 7 | 9671 | 7411 | 6527 |
| 57 / 9 / yes / 113 / no | 71 / 2 / 68 / 113 | 145465 | 112273 | 76505 |
| 897 / 113 / yes / 29 / no | 1015 / 2 / 1012 / 29 | 110197 | 75529 | 68645 |
| 113 / 9 / yes / 29 / yes | 128 / 2 / 125 / 29 | 58579 | 38105 | 26105 |

The ledger and measurements must be revisited if input record ownership, source numbering, name-map layout, formatting templates, library provenance or the pinned compiler changes. This constructor supplies no graph arrays or scratch, names or lazy caches, source refresh, wire model, Timer lifetime, publication backing or positive service certificate.

### Borrowed graph indexing

`GraphIndexPlan::inspect(&AdmittedInput, &Job)` borrows the exact successful paired input and keeps all upstream credits live. The receiver-bound private input accessor checks the paired failure first, including packed-library error priority. A prior failure propagates by borrowed reference. No external input, packed library or name provider can be substituted. Inspection computes layouts and complete error-template lengths without allocation, work charges or early semantic validation.

The shared private builder checks strict source order, copies source IDs, initializes the sparse source-ID-to-input-position array with `NONE`, fills its live positions and visits pins in source order to validate cell references and collect `(cell, (library pin, input position))` pairs. A pair requires both membership fields. Mixed `Some`/`None` records retain their ordinary treatment. The first order error precedes cell errors; the first contributing bad cell wins. This boundary ends immediately before cell CSR construction. Duplicate library-pin numbers and missing net pins are checked by the ordinary graph continuation.

For N input pins, M equal to the last source ID plus one (or zero when empty), and K records having both membership fields, the named ledger is:

| Owner | Planned backing |
|---|---|
| `source_ids` | N `SrcPin` values |
| `positions` | M `u32` values, including sparse holes |
| `cell_pairs` | K `(u32, (u16, u32))` values, including Rust layout padding |
| `error_text` | Largest complete order, cell, pin-range or cancellation message |

The peak is the checked sum of all four terms, covering a late diagnostic while every array is live. Each fresh vector reserves once, fallibly, and every initialization, push and indexed write checks its inspected and reserved extent. One fallible final String reservation uses the existing counting formatter and bounded writer. No maps, nested arrays, names, sort scratch or notes occur here. The existing vector and raw-vector layout evidence applies without a new dependency [@rust-vec-layout] [@rust-rawvec-layout].

Materialization consumes the plan, checks cancellation without allocation and calls admission once before construction. Refusal is returned unchanged. `PreparedGraphIndex` exposes only bounds, actual retained capacities and borrowed status/failure. Partial arrays and final payload, including late diagnostic text, drop before the full-peak guard. The paired owner's input, packed output and upstream backing stay separately charged through its borrow. Legacy `Graph::build` uses this same private prefix and moves its three vectors into the unchanged continuation. The prefix preserves its original cancellation checkpoints and charges no work, including with a zero-budget job.

On the pinned compiler and `aarch64-apple-darwin`, exact fresh reservations at counts 0, 1, 3, 4, 7, 8, 14, 15, 16, 28, 29, 56, 57, 112, 113, 896 and 897 measured 4N source-ID bytes, 4N position bytes and 12N padded pair bytes. Every window was valid and ended with zero live bytes. Complete prefix windows with the pair and jobs prepared outside the probe measured:

| Dead raw pin rows / attached leaf inputs / ports only | N / M / K | Peak bound | Measured peak | Returned backing |
|---|---|---|---|---|
| 0 / 0 / yes | 2 / 2 / 0 | 64 | 16 | 16 |
| 0 / 3 / no | 6 / 6 / 4 | 144 | 96 | 96 |
| 4096 / 1 / no | 4 / 4100 / 2 | 16494 | 16440 | 16440 |
| 3 / 113 / no | 116 / 119 / 114 | 2360 | 2308 | 2308 |

Each fixture has two top output ports. Non-port-only fixtures also have one disconnected leaf output record. A synthetic three-pin late cell error has 12 source-ID bytes, 40 position bytes and 24 pair bytes: its bound is 124, measured peak 117 and surviving complete message 41 bytes. Cancellation immediately after admission retains 13 message bytes. All windows are valid, end with zero live bytes and observe no constructor-owned payload when credit releases. These are serial requested-layout measurements, without worker execution.

The ledger and evidence must be revisited if prefix ownership, source numbering, tuple layout, error templates or the compiler changes. This owner supplies no CSR, stable sorting, loop search, levels, Names, graph consumer, Timer, runtime-owner or positive service certificate. Positive bounded view timing remains unavailable.

### Arcs and vertices

`Graph::build` makes the arcs in source order: for each cell its library arcs in `.sclib` order, then for each net its connections from the driver to the sinks in order. Arc IDs are those positions. A cell arc whose pins are not both in the graph (an unconnected pin) is left out. The kinds are:

| Kind | Arcs | In the levels |
|---|---|---|
| `Cell` | combinational and three-state arcs, and clear and preset arcs with `timing.preset_clear_arcs` | yes |
| `Cell`, cut | clock to output of a register, and every combinational (data to output) arc of a latch | no: the output pin starts a path at level 0 |
| `Check` | setup and hold | no |
| `Net` | driver to sink | yes |
| not in the graph | recovery, removal, minimum pulse width and non-sequential arcs (`TIM0304`) | |
| not in the graph | clear and preset arcs with `timing.preset_clear_arcs` false, the default (`TIM0110`) | |

**Preset and clear arcs.** By default the arcs from an asynchronous preset or clear pin to the output of a register are not in the graph, so no path goes through them and a reset path ends at the reset pin. This is the documented default of OpenSTA, whose `sta_preset_clear_arcs_enabled` is 0 [@opensta-variables]: the reference timer of the correlation does not search these paths either. With them, the critical path of a design is often the path from a reset synchroniser through the clear arc of every register it resets, a path that sign-off checks as recovery and removal, not as setup. `timing.preset_clear_arcs` makes them delay arcs. Recovery and removal checks end at the reset pin and do not need the arcs. What would change it: a reference timer or flow that times paths through a reset pin to a data endpoint by default.

Vertices are numbered by level, then by source pin ID, so a level is a contiguous range (`level_start`) and the numbering does not depend on the thread count. Each range ends with `ceil(len * timing.level_spare)` spare slots (`Graph::free`), which hold no pin; a topology edit gives a new vertex a spare slot of its level (see [Incremental timing](/design/timing/incremental-timing/)). The level of each vertex is in `Graph::vlevel`; a vertex whose level is not that of its range (added without a spare slot, past the last range, or moved by an edit) is in the overflow list of its level (`Graph::overflow`), and a pass runs a level as its range and then its overflow list (`Graph::level_verts`). The order of a graph as built is `Graph::key`, the level then the source pin; `Graph::canonical` gives the live vertices in that order whatever the layout. Fan-in and fan-out are stored as CSR with the rows an edit replaced kept apart (`graph::Rows`), each in source order: the arcs of the cell of the vertex in `.sclib` order, then its net arcs by the source pin of the sink, which in a graph as built is arc ID order. The `ArcTable` has `from`, `to`, `kind`, `disabled` and `cut`; the model of a cell or check arc is in `Graph::models`. The net table has the driver vertex, the sink vertices in the order of `Graph::key` (ascending vertex order in a graph as built) and whether the net is a constant.

**Constant nets.** A net tied to 0 or 1 (`SrcNet::constant`) or driven by the output of a tie cell (a library output whose function has no variable and that has no three-state condition, `PinRec::tie`) is a constant (`NetTable::tie`). Its net arcs are made disabled, so they do not count for levels and carry no arrival: the arc enable of scenario 0, the hook that case analysis would use too. Constants are not propagated through logic: a gate with a constant input and a timed input is timed through the timed one. A vertex that only constant nets reach (a sink of one, or a vertex whose fan-in arcs are all timed arcs from such vertices; clock pins and cut arcs never count) is tied (`constants::tied_vertices`), and an endpoint that is tied is not timed (`TIM0275`, see `timing-engine`). This is the minimal rule of spec section 4.

### Levels

The level of a vertex is the length of the longest path of counting arcs that ends at it, found by counting in-degrees ([@kahn62]) one level at a time. An arc counts unless it is a check, is cut or is disabled. A cut arc is timed; it only starts a path. The latch rule follows spec section 6: latch data to output is outside the levels, so a latch never forms a loop.

### Loops

Loops are the strongly connected components of the counting arcs with more than one vertex, or with an arc from a vertex to itself ([@tarjan72], iterative with an explicit stack). Each is broken at its arc with the lowest `(source ID of the start pin, arc ID)`: the arc is disabled and `TIM0103` (warning) lists the pins of the loop in order, from the start pin through the shortest way back, and the disabled arc. Breaking one arc can leave a smaller loop in the same component, so the search repeats until none is left; each break has its own warning. Paths through a disabled arc are not timed.

### Values

`Values` holds the arrays of one scenario: arrival and required times `(slot * 2 + el) * 2 + rf`, slew `(vertex * 2 + el) * 2 + rf`, the first and the end slot of each vertex (`tag_lo`, `tag_hi`) and the tag of each slot. A full update lays out the slots level by level, in the order each level runs its vertices; an incremental update gives a vertex with no slots its run in the append area after them. What an incremental update must compute again is kept apart, as ordered sets of vertices (see [Incremental timing](/design/timing/incremental-timing/)). A value that was not computed is NaN. The slew array has four values per vertex from the start and keeps its allocation; the tag slots, and the arrival and required arrays that follow them, start empty and are rebuilt by every full update (the tag slots and arrivals grow by exactly the slots of each level, the required times are allocated once after the forward pass); they have one slot per tag that reaches a vertex (none for a vertex that no launch reaches, and for the pins of the clock network).

| Array | Element | Count per pin at one tag slot | Bytes |
|---|---|---|---|
| arrival, required | `f64` | 4 each | 64 |
| slew | `f64` | 4 | 32 |
| tag first and end slot, tag slot | `u32` | 1 each | 12 |
| arc delays: values at two edge pairs, mask of the pairs (`prop::delays`) | `f64`, `u8` | per arc | 33 |
| arcs: from, to | `u32` | per arc | 8 |
| arcs: kind | 8 bytes | per arc | 8 |
| arcs: disabled, cut | `u8` | per arc | 2 |
| fan-in, fan-out | `u32` | per arc, twice, and per vertex, twice | 8 per arc, 8 per vertex |
| models | 24 bytes | per cell arc | 24 |
| vertex source, source vertex | `u32` | 1 each | 8 |

The budget is 320 bytes per pin. Measured with the counting allocator (page [Timing speed](/design/timing/timing-speed/)): 333 bytes per pin on `ibex-small` and 406 on a generated netlist of a million cells, the database excluded.

The forward pass stores the delay of every arc by analysis kind, input edge and output edge (eight values), but a unate arc has values at two of the four edge pairs and a clock-to-output arc at the two pairs of its active edge. So an arc keeps the values of at most two pairs and a mask of the pairs that hold one; an arc with values at three or four pairs (a non-unate arc between data pins) is kept whole in a side table ordered by arc ID. A pair holds no value when both analysis kinds are the canonical NaN, so the delays read back bit for bit. On pulp_c910 (7,524,521 arcs, 10,285,796 pins) that is 248 MB against 482 MB for eight values per arc.

The CSR tables of the graph (fan-in, fan-out, the sinks of a net, the pins of a cell) are built by a counting sort: one pass counts the rows, one places each item at the cursor of its row, so items keep their input order within a row and no sorted copy of the pairs is made.

### Clock network

`cons::clocks::trace` runs after constraint resolution, one clock at a time in clock order (resolution runs it first on the clocks alone when an `all_registers` query selects registers by clock, and the timer then runs it again on the resolved constraints, with the same result). From each source of a clock it follows net connections and the combinational arcs of cells that are not cut (buffers, inverters, the clock to gated clock arc of a clock gate, and plain gates and muxes; the data arc of a latch is cut) to the clock pins of registers, latches and clock gates. Through a plain gate (a cell that is not a buffer, an inverter or a clock gate) the trace keeps only the part that leads to a clock pin (decision D15 on [Timer requirements](/design/cts/timer-requirements/)). A clock pin is the related pin of a clock-to-output arc (`rising_edge`, `falling_edge`) or of a check arc. The result is a `ClockNet`: the clock pins with the clock and the polarity at the pin, and a bitset of members. A rising edge at the source is a rising edge at a pin of polarity `Rise` and a falling edge at a pin of polarity `Fall`; a negative-unate arc flips the polarity, and a non-unate arc gives both polarities (`TIM0276`). Members are the sources, the pins in between and the clock pins; they are left out of data paths. At any other pin the clock stops being a clock: a data pin of a register or latch, an asynchronous pin, a pin with a check, an input with no combinational arc, a gate input whose gate leads to no clock pin, or an output port. The pin is not a member. From there the clock is data, launched at its ideal arrival (edge time plus latency, slew 0, both edges of the pin), and it is timed through the logic behind the pin like any other launch; a clock forwarded to an output port with an output delay is checked there. Each such pin except an output port is `TIM0274`. The other inputs of a plain gate that the clock passes, when they are not members, gate the clock: the gated clock carries no data, so the paths to such a pin end there, and its clock gating check is not done; the pins are one note `TIM0514` with the count and the first three pins (a tied pin and a pin of a gate that carries the data of a generated clock on a register output are left out). A clock also stops at a pin that another clock is defined on (a source of `create_clock`, or a pin of `create_generated_clock`): the clocks of that pin are the ones defined on it. That rule is the timer's own. The network is ideal (see `timing-engine`).

A generated clock is traced from its own pins, after its master. Before that, the pass finds the master among the clocks already traced, those that reach all the `-source` pins of the clock as members of the network (a pin where a clock only starts as data does not count), and makes its period and edges from the master as the source pins see it, inverted through an inverting path (see [Constraint resolution](/design/timing/constraint-resolution/)). No such clock is `TIM0271`, more than one `TIM0270`, a master that reaches a source pin with both polarities `TIM0279`, two source pins with opposite polarities `TIM0281`, edges that cannot be held exactly `TIM0280`, and a derivation the SDC reader refuses `TIM0001`; each fails the build of the timer. A generated clock starts with polarity `Rise` at its pins: its waveform already holds `-invert`.

A generated clock on register outputs (pins that a clock-to-output arc ends at, such as the output of a divider flop) is, between its pins and its first clock pins, a clock only on the paths that lead to a clock pin: the trace keeps the members there that lead to a clock pin and drops the rest, with no start as data and no `TIM0274`. Elsewhere in that part the output is data that the register launches with its master through the clock-to-output arc, so every kept member between its pins and the first clock pins (its pins, and the buffers and inverters between) also carries that data (`ClockNet::launches`). Behind a clock pin (through the clock to gated clock arc of a clock gate) the register output does not reach as data: the network there is an ordinary one, kept whole, with no data arrival, and a clock that reaches a data pin there starts as data with `TIM0274`, as with a clock defined on a port. A toggle divider, whose output feeds its own data pin through an inverter, directly or behind a buffer that also drives the clock pins, so times the feedback as a path of the master from the clock pin of the divider to its data pin. `TIM0276` names only the non-unate arcs whose output the network keeps. This is the timer's rule.

**Propagated clocks (designed, not built).** Propagated clock arrivals come from a clock pre-pass that runs before the data pass, because the cut launch arcs keep the clock depth out of the data levels: the members of the clock network get their own levels (the depth in the clock trace, generated clocks after their masters), and the pass runs the same chunked per-level kernel and barrier as the data passes. Its results sit in a dense array with one entry per `ClockNet::reach` entry (early and late, rise and fall, arrival and slew), indexed by scenario; the data pass starts the paths of a register from that entry, and the register output stays at level 0. A clock forest index (parent, depth and lowest common ancestor per member and clock) sits next to it. The decision, its evidence and its revisit condition are C0-D1 and C0-D9 on [Timer requirements](/design/cts/timer-requirements/).

### Ideal networks

Decision: `set_ideal_network` makes an ideal data network, resolved by `cons::ideal::trace` (it runs at the end of `cons::clocks::trace` and its set is kept in `ClockNet::ideal_net`).

- Sources are the named ports and pins. A net given instead is taken as its driver with `-no_propagate` (`TIM0284` when the option was not given, `TIM0285` for a net with no driver).
- A net with an ideal driver makes all its load pins ideal.
- A combinational cell output is ideal when every combinational arc into it starts at an ideal pin or at a quiet pin (no enabled fan-in arc: an unconnected pin or a constant net) and at least one is ideal. A cell with a timed input stays timed.
- The network stops at the pins of registers and latches: their pins are ideal, nothing behind them is (the arcs that start paths are cut, `TIM0515` counts the pins). `-no_propagate` limits the network to the net of the source.
- An arc with both ends in the network has delay 0 and output slew 0, whatever the load; the net arc gives delay 0 and slew 0 to the load pin. The wire model leaves the net out. The source itself keeps its arrival and slew (an input delay, a driving cell, the cell that drives a named pin).
- A design-rule check or a cap on high-fanout nets must skip a net whose driver is in the set (`ClockNet::in_ideal_net`; the timer has neither yet); a reset is ideal only when the SDC says so.
- `set_ideal_latency` and `set_ideal_transition` are read with a warning (`SDC0015`) and not applied: the network has zero latency and zero transition.

Evidence: the SDC application note [@sdc22, p. 21] lists the commands and their options (the inventory of the reader cites it); no source we hold states how the network is found from the named objects, so the propagation rule is our own definition, chosen so that no timed data path is made faster (a gate with a timed input is not made ideal, which would zero the arc of its timed input too). OpenSTA has no ideal networks: it times every net and cell, so there is no reference timer for the rule. Our tests (`ideal_tests`): a reset through a tree of inverters and an AND reaches the reset pin of a register and the data pin of another with the arrival of the port and slew 0, and an unmarked reset is timed; a gate with a timed input, the output of a latch and the output of a register are not ideal; `-no_propagate` stops after the first net and the slew of the port is not seen at the load pin. Mutations that fail a test: arcs not zeroed, a cell taking the state with a timed input, `-no_propagate` ignored, net arcs not zeroed, the latch arc not cut.

What would change it: a published statement of the propagation rule; a reference timer with ideal networks that disagrees; real constraint sets where the network must pass a gate with a timed input (for example a reset ANDed with a data signal), then a per-input rule is needed.

### Tags

A tag is the launch clock, the edge of the clock at its source, the origin of the path (`Origin::Port` for a path that starts at an input port with an input delay, `Origin::Internal` for one that starts at a register or at a pin where a clock starts as data) and an exception state (see "Timing exceptions" below). The origin keeps the paths of an endpoint apart by where they started, so a summary can class them from the tag; it changes no slack, since the slack of an endpoint is the minimum over its slots and a maximum merge is exact. Arrivals that agree in all four fields share a slot of a vertex and merge: late takes the larger value, early the smaller. Tags get their IDs at the barrier of a level: the exception states that are new in the level are interned first, then the tags that are new in the level are collected from all its vertices, sorted by `(clock, edge, origin, exception)` and numbered in that order, so an ID depends on the design and never on the thread count. The slots of a vertex are sorted by tag ID, which lets the backward pass find the slot of a tag at the end of an arc by binary search.

### Propagation

Both passes are block-oriented, a level at a time: the blocks are processed in level order, where a block is in level `k` when the longest path back to a primary input has `k` blocks [@hit82]. The parallel split of a level and its barrier are the timer's own formulation. A level reads only lower levels (forward) or higher levels (backward), so its vertices are independent.

**Forward.** `for_chunks_mut` over the vertices of a level, in chunks of `timing.grain`, gives each vertex a result record (its tags with their arrivals, its slew, the delays of its fan-in arcs). A level runs in pieces of 65 536 vertices: the slew, arc delays and arrivals of a piece are stored at once (a vertex reads lower levels only, so no vertex of the level sees them; the arrivals go to the arrival array in the order the level runs its vertices), and only the tag of each new slot, the slot count of each vertex and the new exception states wait for the barrier, in one flat buffer for the level, so the records of a level never all live at once. The barrier of the level then interns the new tags, scans the slot counts into offsets (`exclusive_scan`), writes the tag IDs and sorts the slots of each vertex by ID, the arrivals moved with them. A vertex reads its fan-in arcs in arc order:

- the clock-to-output arc of a register starts the paths of its output at the ideal arrival of the clock pin, for each clock that reaches the pin;
- an input port starts a path for each input delay (`clock`, `-clock_fall`, early or late, rise or fall), with the incremental delay of its driving cell due to the load of the port added [@bc09, section 7.7.1, p. 213] (we read it as the delay of the arc of `set_driving_cell` at the load of the port's net minus its delay at load 0; the reading is ours, the book does not say how the incremental delay is computed; in estimate mode load 0 lies below the fit range and is clamped, see [Delay calculation](/design/library-and-delay/delay-calculation/)) and the slew of the driving cell or of `set_input_transition`;
- a net arc has delay 0 and passes the slew on, or with a wire model the delay and slew of the sink;
- a cell arc looks up delay and slew at the input slew of the causing edge and the load of the net it drives (`DelayCalc::arc`); an edge for which the arc has no table gets no arrival;
- a pin where a clock starts as data has the ideal arrival of the clock;
- the data-to-output arc of a latch carries the time its data leaves the data pin in the round before (see "Latches and time borrowing" on `timing-engine`): late when the latch borrows, early always.

The slew of a vertex is one value per analysis kind and edge: the largest over the arcs that reach it for late, the smallest for early. The load of a net is the sum of the sink pin capacitances for the edge at the sinks, in sink order, plus the load of the output ports on it (the largest for late, the smallest for early). With `timing.wire = steiner` the load is the total capacitance of the pi model of the net or, with the Ceff net model, the effective capacitance for each driving arc; the sink delay and slew come from the Elmore delay of the sink. The trees do not depend on slews and are built before the pass; the driver of a net in the clock network has no tree.

**Backward.** The required times at endpoints come from the checks (see `timing-engine`). Then, from the last level, the required time of a slot is the required time of the same tag at the end of each fan-out arc minus the delay of the arc that the forward pass stored: the minimum over the fan-out for late, the maximum for early. A level's slots are a disjoint slice of the array, so `for_chunks_mut` computes them in parallel.

Both passes charge the job once per level with the number of its vertices. The slack of a vertex is the required time minus the arrival (late) or the arrival minus the required time (early), the minimum over its tags.

### Timing exceptions

`set_false_path`, `set_multicycle_path` and `set_max_delay` resolve to `Exception` records, one per check (see [Constraint resolution](/design/timing/constraint-resolution/)): a kind (false, a maximum delay in ps, or a multicycle with its multiplier and reference clock), the check (setup or hold), the data edge at the endpoint, a `-from` set, one set per `-through` in order and a `-to` set. A set holds pins and ports, cells (with the pins they stand for) and clocks. The timing is exact: an exception applies to a path only when the path matches all of its lists, which the tags carry.

```mermaid
flowchart TD
  launch["launch: the exceptions whose -from matches the startpoint, at their first -through list"]
  through["a pin of the next -through list of an exception: on to the list after it"]
  endpoint["endpoint, per check, capture clock and data edge: the exceptions with every -through list passed whose -to and edge match"]
  winner["the one of highest precedence: drop the check, or move its edge"]
  launch --> through --> endpoint --> winner
```

**Exception state.** The exception state of a tag is a sorted list of entries `(exception, next -through position)`, interned in the tag table (`ExcStates`; state 0 is the empty list). Only exceptions with a `-from` or a `-through` are tracked in states; one with only a `-to` depends on the end of the path alone and is looked up at the endpoint by its `-to` pins and clocks (`ExcIndex`). A launch starts in every tracked exception whose `-from` it matches, at position 0: a `-from` clock matches the launch clock; a `-from` pin matches the startpoint, which is the clock pin or the output of a register or latch [@bc09, pp. 260 and 266] or an input port (a path from a pin where a clock starts as data matches by its clock); a `-from` cell matches by its startpoint pins; an empty `-from` matches every launch. The output of a latch that borrows starts a path of the latch clock, so it starts in the state of the latch as a startpoint, the same state as its enable-to-output launch. Each vertex then moves the state of every tag it computes on: an entry whose next `-through` list holds the vertex goes to the list after it, the earliest match, so `-through a -through b` matches a path through `a` and then `b` and never one through `b` and then `a` [@bc09, section 8.4, p. 273]. A position equal to the number of lists means every list was passed. Tags with different states never merge; two tags whose states become equal at a vertex merge there (late the larger, early the smaller arrival), since the rest of the path treats them alike.

A vertex is computed in parallel with the others of its level, so it keeps a state the table does not have yet as a pending state in its result. At the barrier of the level the pending states of all its vertices are sorted by their entries and interned in that order, and only then the tags. A local incremental update that would need a new state has new tags, so it runs a full update (see [Incremental timing](/design/timing/incremental-timing/)). A vertex in a `-through` list finds the moved state of each tag and the tags that merge through maps, so a vertex with many tags is not quadratic.

**Bound.** Each state splits the tags of its paths, so the states bound the tag slots that exceptions add. `timing.exc_states` (65 536, `proposed`, not measured) is the most states an update may intern, the empty state included; more stops the update with `TIM0512`, naming the limit. After every update with a state other than the empty one, the note `TIM0513` gives the number of states and tags. 500 point-to-point maximum delays (`-from` a clock pin `-to` a data pin, one per flop pair) make 501 states, one per launching flop.

**Backward pass and paths.** The tag of a path at the end of an arc is the tag at its start with the state moved on by the end vertex (`prop::exc::Stepper`). The backward pass reads the required time of that tag at the end of each fan-out arc, and a path walks back to the slots whose tag becomes the tag of the current vertex, and forward along the same mapping.

**At the endpoint.** For each check, capture clock and data edge of a tag (`checks::flop::captures`), the exceptions that apply are the tracked ones of its state with every `-through` list passed and the `-to`-only ones; each must be of that check, match the data edge (`-rise_to`, `-fall_to`) and match the endpoint pin, a cell of it, or the capture clock in its `-to` (an empty `-to` matches every end). Of these, one wins:

1. by kind: a false path, then a maximum delay, then a multicycle, then the default check;
2. of two maximum delays, the smaller value (then the later command);
3. of two multicycles, the more specific one: the most specific object in any of its lists, a pin or port (or net), then a cell, then a clock; then the later command;
4. of two false paths, the later command (they act alike).

A maximum delay overrides "any default single cycle timing paths and any multicycle path constraints for such paths" [@bc09, section 7.11, p. 222], which gives it precedence over a multicycle. Of several constraints such as maximum delays on a path "the most restrictive constraint is the one always checked" [@bc09, p. 223], so of two maximum delays the smaller wins, however wide or late the other. The SDC application note gives the syntax of the three commands only [@sdc22, Table 5, pp. 20, 22 and 23]. No held source states that a false path wins over a maximum delay, or the order of two multicycles by specificity and command order: these are the timer's own rules.

The winner acts on the check (see [Timing engine crate](/design/timing/timing-engine/)): a false path drops it; a maximum delay `d` sets the setup edge to the launch edge plus `d`; a multicycle moves the edge. A setup multicycle `N` moves the setup edge `N - 1` periods later [@bc09, section 8.3, p. 262], in capture clock periods by default (`-end`) or launch clock periods with `-start`; the hold edge stays one capture period before the setup edge, so it moves with it [@bc09, p. 264]; a hold multicycle `M` moves the hold edge `M` periods earlier than that [@bc09, p. 262], in launch clock periods by default (`-start`) or capture clock periods with `-end` [@bc09, p. 288]. The hold check follows a setup multicycle only when the setup check of the same path, capture clock and edge has a multicycle as its winner. A maximum delay sets the setup check only. Periods are counted on the exact waveforms of the clocks (`cons::Exact`), so a generated clock moves its edges by its own exact period.

## Evidence

Sources: [@kahn62] (levels); [@tarjan72] (loops); the SDC application note [@sdc22, p. 12] (the wildcards `*` and `?`, matched across levels as text); Bhasker and Chadha [@bc09] for the exceptions: section 7.11 (maximum delay, p. 222), section 8.3 (multicycle paths, pp. 260 to 271, and across clock domains, pp. 285 to 294) and section 8.4 (false paths, pp. 272 and 273).

Own tests:

- A random DAG of 50 000 pins (16 000 two-input gates and 2000 ports, from a fixed seed) gives the same graph at 1, 8 and 16 threads, with every counting arc going up a level and every level in source order (`build_is_deterministic`).
- A ring of three inverters is broken at the arc of its lowest start pin and listed in order; a ring numbered the other way is broken at a net arc, whose ID is higher than every cell arc (`loop_broken_at_lowest_arc_tim0103`, `loop_break_uses_the_lowest_start_pin_before_the_arc_id`).
- A flop behind a two-buffer clock path has its output at level 0 and its data pin after the inverter, not after the clock (`flop_cuts_clock_to_q`).
- The net arcs of a tie cell output and of a net tied in the database are disabled, those of other nets are not (`const_net_disables_arcs`); a generated clock on a buffer output stops the master there (`a_clock_stops_at_the_pin_of_a_generated_clock`); a clock through the clock gate arc reaches the flop behind it and the gate output is a member (`clock_through_icg_is_clock_network`). Mutations: keeping the arcs of a constant net enabled fails `const_net_disables_arcs`; dropping the stop at the pin of another clock fails `a_clock_stops_at_the_pin_of_a_generated_clock`; treating the clock gate arc as data fails `clock_through_icg_is_clock_network`.

Exceptions (`timer::exc_tests`, against the hand library, each value against the same design without the exception): a false path from a clock pin to a data pin leaves the endpoint without a check and with `TIM0511`, not `TIM0505` (`false_path_from_to_removes_check`); a false path through one of two reconvergent branches leaves the other checked, with the slack of the path through it (`false_path_through_only_matching_branch`); two `-through`s match in path order only, and a required time and a path cross the pin that moves the state (`through_order_matters`); a setup multicycle of 2 moves the setup slack by exactly one period, and `-start 3` by two (`multicycle_setup_2_moves_edge`); the hold slack moves with it, and a hold multicycle of `N - 1` moves it back (`multicycle_hold_default_after_setup`); across a 1000 ps and a 500 ps clock a hold multicycle of 1 moves the hold slack by 1000 ps by default and with `-start` and by 500 ps with `-end` (`multicycle_hold_start_reference`); a maximum delay of 300 ps moves the setup slack by exactly -700 ps and leaves hold, and to an output port keeps the output delay (`max_delay_sets_required`); of two maximum delays the smaller wins in either order, a wide one from the clock over a local one to the pin (`two_max_delays_the_smaller_is_checked`); 500 point-to-point maximum delays each check their own pair, make 501 states with `TIM0513`, and a limit of 100 is `TIM0512` (`many_point_to_point_exceptions`); the examples of Bhasker and Chadha across clock domains, from a 20 ns to a 5 ns clock with `-end` 4 and 3 (setup edge 20 ns, default hold edge 15 ns, back to 0) and from a 5 ns to a 20 ns clock with `-start` 2 and 1 (setup 10 ns after the launch, hold back to 0) [@bc09, pp. 285 to 294] (`bc09_slow_to_fast_end_4_3`, `bc09_fast_to_slow_start_2_1`); a multicycle at a latch moves its window and a maximum delay bounds it, with a plain setup check at the end of a window that ends before the latch opens (`latch_multicycle_moves_the_window`, `latch_max_delay_bounds_the_borrow_window`); an output whose maximum delay a false path overrides is `TIM0511`, not `TIM0501` (`a_false_path_at_an_output_without_delay_is_not_tim0501`); `-rise_to` and `-fall_to` select the data edge (`rise_to_and_fall_to_select_the_data_edge`); a `-to` clock on an exception with a `-from` applies where that clock captures (`to_clock_on_a_tracked_exception`); `TIM0255`, `TIM0256` and `TIM0257` (`through_a_clock_network_pin_is_tim0255`, `from_a_clock_port_is_tim0256`, `rise_to_a_clock_is_tim0257`); a maximum delay between ports without I/O delays (`unclocked_max_delay_port_to_port`); an output port without an output delay is an endpoint with a check, counted in the worst slack and not `TIM0501`, for a maximum delay from a port with no `-to`, through a pin only and from a clock, and one that no matching path reaches is `TIM0501` (`max_delays_make_outputs_without_delay_endpoints`); a clock named `(unclocked)` that captures an output has rows of its own next to those of the checks with no capture clock, and its path query finds only its paths (`a_clock_named_unclocked_is_not_the_unclocked_group`, and in `sc-app` `checks_with_no_capture_clock_have_metrics_of_their_own`: `timing.wns.setup.(unclocked)` and `timing.wns_unclocked.setup` are separate metrics with different values, no metric twice, and `null` as the capture clock at the output without an output delay and as the launch clock from the port without an input delay); a path with no launch clock at a latch data pin is checked like at a flop and does not pass the latch (`an_unclocked_path_ends_at_a_latch_data_pin`); `-through` a clock gate cell, whose enable is a data pin, is not `TIM0255` and its clock pin is (`through_a_clock_gate_cell_is_not_tim0255`); 64 launch states meet at one `-through` pin, each moved on and none merged, with a multicycle per state, a maximum delay over all, and a multicycle of one state that moves only its path (`many_through_states_meet_at_one_vertex`); the precedence by kind in every order of the commands (`precedence_false_over_max_over_multicycle`) and by specificity and order (`specificity_pin_over_clock`); `TIM0251`, `TIM0252` and `TIM0253` with their spans, the last a warning that leaves the check as it was (`max_delay_internal_pin_is_tim0251`, `mcp_without_setup_or_hold_note_tim0252`, `false_path_from_internal_pin_is_tim0253`); a false path and a multicycle between a clock and a generated clock (`exception_clocks_may_be_generated`). `exception_tags_deterministic_1_8_16` (`tests/it/determinism.rs`) times 8000 sky130 cells with false paths through two lists, multicycles from cells and to pins and a maximum delay to ports, at 1, 8 and 16 threads and a grain of 3: the tags (more than without the exceptions), every value and 600 paths are the same. Mutations: a backward pass that keeps the tag across a `-through` pin fails `through_order_matters` and both sky130 tests; a hold edge that does not follow the setup multicycle fails three tests; a precedence by kind turned around fails `precedence_false_over_max_over_multicycle`. The incremental property test with exceptions also has latches and checks that states other than the empty one exist.

No crate gives a levelised CSR with arrays of values (see "Timing engine crate"); `sc_io::glob` is the step-counted matcher of the DEF loader, lifted so both read the same rules.

## Revisit when

- the speed task measures more than the budget per pin, or a level pass is not balanced (level sizes are in `level_start`);
- tri-state buses get a model (`TIM0104` and the rule for bidirectional pins then change);
- case analysis disables more arcs: `disabled` is the hook (the constant nets already use it, at build time), and levels would have to be rebuilt when it changes;
- the shared-module error is lifted by flattening shared modules in the timer;
- a held source states the precedence of exceptions, or a comparison with a reference timer disagrees on it; path segmentation makes internal pins startpoints and endpoints of a maximum delay; designs with many `-through` exceptions show many tag slots per pin, or real constraint sets need more states than `timing.exc_states` (then the default is measured).
