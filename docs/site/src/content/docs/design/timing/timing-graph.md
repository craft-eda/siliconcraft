---
title: Timing graph
---

## Decision

The timer builds one levelised pin graph from a `TimingSource`. The core never reads the database: it reads flat pins, nets and cells in the source's own ID order, so a source that is not a database (the test source, later the Bit IR and Word IR of M2, #117) feeds it the same way.

### The source

`TimingSource` has four methods:

- `input(lib, job)` gives `GraphInput`: pins (`SrcPinRec`: ID, kind, cell, pin number in the cell), nets (`SrcNet`: name key, driver, sinks in ascending ID order, constant) and cells (`SrcCell`: a library cell, or arcs the source gives itself as `ArcModel`). Pin IDs are strictly ascending. `SrcPin` is an opaque number to the core.
- `objects()` is an `ObjectIndex` for the constraint resolver: `find(kind, pattern, budget)` returns the objects of a `QueryKind` whose flat name matches a wildcard pattern, in index order, and charges every matching step to the budget (`TIM0107` when it runs out, naming the pattern). `kinds()` says which kinds the source answers; the Bit IR source answers ports and registers only. `name(obj)` is the name of an object, `all_names(obj)` every name it is found by (a joined net has one per member net), `port_kind(pin)` the direction of a port and `lib_cell(cell)` the library cell of a cell, for `all_inputs`, `all_outputs` and the pins of `all_registers`.
- `names()` gives `Names` for messages (a pin name and a net name).
- `location(pin)` gives the pin position in DBU, or `None` when it is not placed.

`tests/source_trait.rs` has a source of plain vectors with logical-effort arcs (`ArcModel::Line`) and builds a graph from it with no database table.

### The netlist source

`NetlistSource::new(&Snapshot)` flattens the design from `design.top`. A leaf instance is an instance of a library cell. The timer requires a uniquified design: a module with a second instance, or an instance inside it, is `TIM0101`, and the fix is `design.uniquify`. No top module is `TIM0102`. The walk and the net joining are `sc_db::hier`, the code that placement uses; the nets on the two sides of a module boundary are joined with a union-find whose root is the lowest net ID, so the joined net is named after its lowest-numbered member (with the path of its module) and the choice does not depend on the order the instances were read in.

Flat names join the levels with `/` (`u1/g/A` is pin `A` of instance `g` in instance `u1`; a bus bit is `name[3]`). A source pin is the `PinId` of a leaf pin, or the number of pin rows plus the `PortId` of a port of the top module, so pins are in ascending order. The pins of module instances are not pins of the source. A net that a module boundary joins is found by the flat name of every member net and listed once, under its own name (that of the lowest-numbered member). A register for `all_registers` is a flop or a latch; clock gates are not.

A pin whose name is not a signal pin of its cell is `TIM0106`. A net with two drivers that drive whatever else is on the net (cell outputs, input ports) is `TIM0104`. A bidirectional pin or port (`inout`) drives its net only when no such pin does, and then the one with the lowest ID drives and the others are sinks; otherwise every bidirectional pin is a sink. A model of tri-state buses is #198, and until it lands the timer does not see contention between bidirectional drivers. A design with library cell instances and no library set is `TIM0108`. A net with sinks and no driver is one folded `TIM0105` note: its sinks are unconstrained startpoints.

`location` is the instance position plus the centre of the pin shapes, with the orientation applied (`sc_core::geom::oriented2`, shared with placement) and rounded down; a port of the top module uses its placed I/O pin.

### Arcs and vertices

`Graph::build` makes the arcs in source order: for each cell its library arcs in `.sclib` order, then for each net its connections from the driver to the sinks in order. Arc IDs are those positions. A cell arc whose pins are not both in the graph (an unconnected pin) is left out. The kinds are:

| Kind | Arcs | In the levels |
|---|---|---|
| `Cell` | combinational, clear, preset and three-state arcs | yes |
| `Cell`, cut | clock to output of a register, and every combinational (data to output) arc of a latch | no: the output pin starts a path at level 0 |
| `Check` | setup and hold | no |
| `Net` | driver to sink | yes |
| not in the graph | recovery, removal, minimum pulse width and non-sequential arcs (`TIM0304`) | |

Vertices are numbered by level, then by source pin ID, so a level is a contiguous range (`level_start`) and the numbering does not depend on the thread count. Fan-in and fan-out are stored as CSR, each in arc ID order. The `ArcTable` has `from`, `to`, `kind`, `disabled` and `cut`; the model of a cell or check arc is in `Graph::models`. The net table has the driver vertex and the sink vertices in ascending vertex order.

### Levels

The level of a vertex is the length of the longest path of counting arcs that ends at it, found by counting in-degrees (Kahn62) one level at a time. An arc counts unless it is a check, is cut or is disabled. A cut arc is timed; it only starts a path. The latch rule follows spec section 6: latch data to output is outside the levels, so a latch never forms a loop.

### Loops

Loops are the strongly connected components of the counting arcs with more than one vertex, or with an arc from a vertex to itself (Tarjan72, iterative with an explicit stack). Each is broken at its arc with the lowest `(source ID of the start pin, arc ID)`: the arc is disabled and `TIM0103` (warning) lists the pins of the loop in order, from the start pin through the shortest way back, and the disabled arc. Breaking one arc can leave a smaller loop in the same component, so the search repeats until none is left; each break has its own warning. Paths through a disabled arc are not timed.

### Values

`Values` holds the arrays of one scenario: arrival and required times `(slot * 2 + el) * 2 + rf`, slew `(vertex * 2 + el) * 2 + rf`, the tag offsets and slots. What an incremental update must compute again is kept apart, as ordered sets of vertices (see [Incremental timing](/design/timing/incremental-timing/)). A value that was not computed is NaN. The slew array has four values per vertex from the start; the tag slots, and the arrival and required arrays that follow them, are rebuilt by every full update and have one slot per tag that reaches a vertex (none for a vertex that no launch reaches, and for the pins of the clock network).

| Array | Element | Count per pin at one tag slot | Bytes |
|---|---|---|---|
| arrival, required | `f64` | 4 each | 64 |
| slew | `f64` | 4 | 32 |
| tag offset, tag slot | `u32` | 1 each | 8 |
| arcs: from, to | `u32` | per arc | 8 |
| arcs: kind | 8 bytes | per arc | 8 |
| arcs: disabled, cut | `u8` | per arc | 2 |
| fan-in, fan-out | `u32` | per arc, twice, and per vertex, twice | 8 per arc, 8 per vertex |
| models | 24 bytes | per cell arc | 24 |
| vertex source, source vertex | `u32` | 1 each | 8 |

The bytes per pin with real arc counts are not measured yet; the budget is 320 bytes per pin at two tag slots.

### Clock network

`cons::clocks::trace` runs after constraint resolution. From each source of each clock it follows net connections, buffers, inverters (a cell with one combinational arc) and the clock to gated clock arc of a clock gate to the clock pins of registers, latches and clock gates. A clock pin is the related pin of a clock-to-output arc (`rising_edge`, `falling_edge`) or of a check arc. The result is a `ClockNet`: the clock pins with the clock and the polarity at the pin, and a bitset of members. A rising edge at the source is a rising edge at a pin of polarity `Rise` and a falling edge at a pin of polarity `Fall`; a negative-unate arc flips the polarity, and a non-unate arc gives both polarities (`TIM0276`). Members are the sources, the pins in between and the clock pins; they are left out of data paths. At any other pin the clock stops being a clock: a data pin of a register, an asynchronous pin, an input of a gate with more than one input, or an output port. The pin is not a member. From there the clock is data, launched at its ideal arrival (edge time plus latency, slew 0, both edges of the pin), and it is timed through the logic behind the pin like any other launch; a clock forwarded to an output port with an output delay is checked there. Each such pin except an output port is `TIM0274`. The network is ideal (see `timing-engine`).

### Tags

A tag is the launch clock, the edge of the clock at its source, the origin of the path (`Origin::Port` for a path that starts at an input port with an input delay, `Origin::Internal` for one that starts at a register or at a pin where a clock starts as data) and an exception state (`ExcState::NONE` until exceptions are resolved, #200). The origin keeps the paths of an endpoint apart by where they started, so a summary can class them from the tag; it changes no slack, since the slack of an endpoint is the minimum over its slots and a maximum merge is exact. Arrivals that agree in all four fields share a slot of a vertex and merge: late takes the larger value, early the smaller. Tags get their IDs at the barrier of a level: the tags that are new in the level are collected from all its vertices, sorted by `(clock, edge, origin, exception)` and numbered in that order, so an ID depends on the design and never on the thread count. The slots of a vertex are sorted by tag ID, which lets the backward pass find the slot of a tag at the end of an arc by binary search.

### Propagation

Both passes are block-oriented, a level at a time (the timer's own formulation). A level reads only lower levels (forward) or higher levels (backward), so its vertices are independent.

**Forward.** `for_chunks_mut` over the vertices of a level, in chunks of `timing.grain`, gives each vertex a result record (its tags with their arrivals, its slew, the delays of its fan-in arcs). The barrier of the level then interns the new tags, scans the per-vertex slot counts into offsets (`exclusive_scan`) and writes the arrays in vertex order. A vertex reads its fan-in arcs in arc order:

- the clock-to-output arc of a register starts the paths of its output at the ideal arrival of the clock pin, for each clock that reaches the pin;
- an input port starts a path for each input delay (`clock`, `-clock_fall`, early or late, rise or fall), with the delay of its driving cell added (the arc of `set_driving_cell` at the load of the port's net) and the slew of the driving cell or of `set_input_transition`;
- a net arc has delay 0 and passes the slew on, or with a wire model the delay and slew of the sink;
- a cell arc looks up delay and slew at the input slew of the causing edge and the load of the net it drives (`DelayCalc::arc`); an edge for which the arc has no table gets no arrival;
- a pin where a clock starts as data has the ideal arrival of the clock;
- the data-to-output arc of a latch carries the time its data leaves the data pin in the round before (see "Latches and time borrowing" on `timing-engine`): late when the latch borrows, early always.

The slew of a vertex is one value per analysis kind and edge: the largest over the arcs that reach it for late, the smallest for early. The load of a net is the sum of the sink pin capacitances for the edge at the sinks, in sink order, plus the load of the output ports on it (the largest for late, the smallest for early). With `timing.wire = steiner` the load is the total capacitance of the pi model of the net or, with the Ceff net model, the effective capacitance for each driving arc; the sink delay and slew come from the Elmore delay of the sink. The trees do not depend on slews and are built before the pass; the driver of a net in the clock network has no tree.

**Backward.** The required times at endpoints come from the checks (see `timing-engine`). Then, from the last level, the required time of a slot is the required time of the same tag at the end of each fan-out arc minus the delay of the arc that the forward pass stored: the minimum over the fan-out for late, the maximum for early. A level's slots are a disjoint slice of the array, so `for_chunks_mut` computes them in parallel.

Both passes charge the job once per level with the number of its vertices. The slack of a vertex is the required time minus the arrival (late) or the arrival minus the required time (early), the minimum over its tags.

## Evidence

Sources: A. B. Kahn, "Topological sorting of large networks", CACM 5(11):558-562, 1962, doi 10.1145/368996.369025 (levels); R. Tarjan, "Depth-First Search and Linear Graph Algorithms", SIAM J. Comput. 1(2):146-160, 1972, doi 10.1137/0201010 (loops); the SDC 2.2 application note p12 (the wildcards `*` and `?`, matched across levels as text).

Own tests:

- A random DAG of 50 000 pins (16 000 two-input gates and 2000 ports, from a fixed seed) gives the same graph at 1, 8 and 16 threads, with every counting arc going up a level and every level in source order (`build_is_deterministic`).
- A ring of three inverters is broken at the arc of its lowest start pin and listed in order; a ring numbered the other way is broken at a net arc, whose ID is higher than every cell arc (`loop_broken_at_lowest_arc_tim0103`, `loop_break_uses_the_lowest_start_pin_before_the_arc_id`).
- A flop behind a two-buffer clock path has its output at level 0 and its data pin after the inverter, not after the clock (`flop_cuts_clock_to_q`).

No crate gives a levelised CSR with arrays of values (see "Timing engine crate"); `sc_io::glob` is the step-counted matcher of the DEF loader, lifted so both read the same rules.

## Revisit when

- the speed task measures more than the budget per pin, or a level pass is not balanced (level sizes are in `level_start`);
- tri-state buses get a model (#198; `TIM0104` and the rule for bidirectional pins then change);
- case analysis (#127) disables arcs: `disabled` is the hook, and levels would have to be rebuilt;
- the shared-module error is lifted by flattening shared modules in the timer.
