# Glossary

The shared vocabulary for SiliconCraft. Use these terms in code, docs, commit messages and diagnostics. The rules:

- **Platform terms** are ours. Use them exactly as written here; don't invent synonyms.
- **Domain terms** are standard industry and academic vocabulary.
- Don't use vendor product names or proprietary tool vocabulary for our own concepts. If a concept has an established academic name, use that.

To add a term, open a `docs(glossary):` commit that adds it in alphabetical order with a one-sentence definition. If the term names a type or crate, include that name.

## Platform terms

| Term | Definition | Code |
|---|---|---|
| Abstraction of wide operators | A wide product, quotient or remainder gets fresh bits instead of a circuit; a model that is wrong for the operator gets a lemma, then an instance for its values, then the operator itself. It is off by default. | `craft_bv::abstraction::Refiner` |
| Action key | A state key and a checked logical command revision that together authorize a whole-command Session action. | `session::ActionKey` |
| Arena | The term store of a bit-vector formula: flat rows, each distinct term once, operands before the terms that use them. | `craft_bv::Arena` |
| Backend | An implementation of a kernel for one execution target: `cpu` (Rust reference), `cxx` (C/C++ via FFI), `gpu` or `tt` (Tenstorrent TT-Metalium). | `kernel::Backend` |
| Band sizing | The sizing of the cells on the worst paths of the endpoints in a band above the worst setup slack, many at a time, judged on the slack of that band: the pass `size_band` that the placed optimisation runs before its setup search. The band is `opt.sizing.band_pct` percent of the shortest clock period. | `sc_opt::size::SizeBand` |
| Bit IR | The bit-level generic representation: an XAG with complemented edges plus `bit.dff`, `bit.latch`, `bit.clock_gate`, multi-output cell nodes and pre-bound tri-state port nodes. Strictly 2-state. | `craft_bit::BitIr` |
| Block | A definition marked with `design.block`, by its RTL name. Synthesis does not cross its ports and flatten does not expand its instances. | `db::blocks` |
| Blockage | A rectangle that keeps instances out (placement, soft placement, or partial placement up to a density limit) or keeps routing off one layer (routing). | `db::BlockageTable` |
| Boundary buffer | The fixed library buffer that flat synthesis puts on a port bit of a scope that a stored constraint names, so the constraint still has an object after the scope is dissolved. It carries the keep mark, is listed by name in a table of the Bit IR and has a row in the hierarchy record; the pin `scope/port[bit]` of the constraint is its output pin. | `craft_bit::BitIr::pin_cell_of`, `db::hierarchy::HBuf` |
| Buffer tree | The buffers inserted between the driver of a net and its sinks, in the module segments of the net: each buffer drives one cluster of sinks or the inputs of buffers below it. | `sc_opt::BufferPlan` |
| Buffered net | A net the buffered-net model times as if an optimal buffering had buffered it (`timing.buffered`), without building the buffers. | `sc_buffer::buffered` |
| Build census | Checked row extents and conservative element and name-byte bounds for timing source, packed-library and graph construction. It counts inputs without reserving heap bytes. | `sc_timing::build::BuildCensus` |
| Build id | The tool version: the crate version plus the git commit and a dirty flag, or `+unknown` when the commit is not known. `cargo xtask` passes the commit and flag to the cargo builds it runs. | `app::BuildId` |
| Building block | A kernel function whose result does not depend on the thread count. Engines use only these for parallel work. | `kernel::try_map`, `kernel::tree_reduce` |
| Bus | A vector of nets or ports with a declared range such as `[3:0]`. Each bit is a separate net or port with a bit index. The range is a `BusTable` row, so a writer repeats `[3:0]` versus `[0:3]`. | `db::BusTable` |
| Caps | The limits of the counts that must fit 32 bits: terms, limbs of constants, nodes of the graph and bits of terms. A count over its limit is the error `SBV0004`. | `craft_bv::limits::Caps` |
| Case analysis | A constant 0 or 1 that `set_case_analysis` gives to a port or pin. The timer carries it, and the constants of tie cells and tied nets, through combinational cells by their Liberty function and disables the arcs they make false. | `sc_timing::constants` |
| Cell family | Library cells with the same logic function and pin map that differ in drive strength or threshold voltage. Sizing moves a cell within its family. Cells that can swap in place without moving also share a footprint class. | `db::library::Family` |
| Certificate | The evidence that an equivalence proof is correct: the register map, the facts about flops and the steps of the proof (`cones.cert`), which a separate checker repeats against claims that it makes itself from `step.aig` and `step.claims`. A verdict `equivalent` exists only with an accepted certificate. | `fc_cert::cones` |
| Certified | The trait of a SAT engine that writes proofs: it says whether the last unsatisfiable answer had its proof accepted by a checker. | `craft_bv::cadical::Certified` |
| Change log | The dirty sets of the epochs a database published last (commits, undo and redo), so that a reader can ask what changed since its epoch. Compaction, a step boundary and loading a checkpoint start it again. | `db::Db::changes_since` |
| Checkpoint | A canonical, hashed, versioned serialisation of the design database at one epoch. | `db::checkpoint` |
| Checkpoint hash | The input hash of a checkpoint over its input checkpoint hash, the schema version, the step's command and step path, and the step key: the resolved semantic knobs in the namespaces the command declares, `run.seed`, `diag.*`, params, hooks and digests of declared input files. Not the tool version. | `db::checkpoint::CheckpointHash` |
| Chunk | A fixed-size column block of 64 Ki rows, shared between snapshots behind `Arc`. Chunks are internal to columns. A checkpoint stores and hashes each chunk separately. | `db::Column` |
| Clock event | In the equivalence check: an edge of a clock port that a register of Gold or Impl is on. A step has any set of them. With a single one and no asynchronous reset it always has that one. | `craft_model::seq::ClockEvent` |
| Clock network | The pins a clock reaches from its sources through nets and the combinational arcs of cells (buffers, inverters, the clock-to-gated-clock arc of a clock gate, and the plain gates and muxes that lead to a clock pin), up to the clock pins of registers, latches and clock gates. The trace stops at any other pin, where the clock is data, and at a pin that another clock is defined on. For an ideal clock a clock pin has the edge time plus the constraint latency as its arrival and slew 0; a propagated clock is timed through the network by the clock pre-pass. Where a clock is data, ideal or propagated, it has the delay of the network from its source to that pin. No pin of the network has a data arrival. | `sc_timing::cons::clocks::ClockNet` |
| Clock pre-pass | The pass of the timer, before the data pass, that times the propagated clocks through their network level by level with the delay calculation of the data pass, and keeps the network latency and slew of each clock at each pin of the network in dense arrays. Empty when every clock is ideal. | `sc_timing::prop::clock` |
| Clock reach flag | A bit per vertex of the timer: the vertex is a clock pin (a clock edge arc or a check arc leaves it) or has a path to one over net and cell arcs, disabled and cut arcs included. Made at each build. A topology edit on a net with no clock network member and no flagged pin cannot change the clock network, so it keeps it without a trace. | `sc_timing::cons::clocks::reaches_clock_pin` |
| Cluster | A group of sinks of one net that one new buffer drives. Sinks that are near each other in the Steiner tree of the net share a cluster. | `sc_opt::NewBuffer` |
| Command | A registered operation with typed parameters and output. It is either a query (read-only) or a mutation; one assembled command and its hooks can commit several journal groups or none. | `api::Command` |
| Compiled library | The immutable binary library produced by `siliconcraft lib build` from Liberty and LEF. It has two hashes. The input hash is the build cache key: it covers the input files, the build knobs and the tool build id. The body digest is the identity of the library, used by designs and checkpoint hashes: it is the blake3 of the body, so identical output keeps its identity across tool builds. The format version is 1; the format is not stable. File extension `.sclib`. | `db::library` |
| Cone (of a move) | The vertices of the timing graph whose arrivals or slews a move changes, found level by level from the pins the move touches and cut at `timing.cone_limit` vertices. `Timer::evaluate` computes it in place, saves every value and table it writes in a journal and restores them from it (also on a panic), and gives the change of the setup slack of the endpoints it reaches. | `sc_timing::Timer::evaluate` |
| Constant net | A net tied to logic 0 or 1, either the shared net `<const0>` or `<const1>` of a module or a named net that an assignment ties. | `db::NetTable::constant` |
| Constraint set | The timing constraints of a design: the constraint file names and the commands in file order, as typed data with object queries unresolved. | `db::Constraints` |
| `config.local` | The non-semantic knob values of a run. Not hashed. | |
| `config.lock` | The semantic knob values of a run, the per-step knobs, hashes and input digests, and the identity. Not stored in checkpoints; each step's checkpoint hash covers its own part. | |
| Conflict budget | The semantic limit of SAT conflicts per call or job. Exhausting it is a result, not an error. | `craft_sat::Budget`, `craft_worker::Budgets` |
| Construct record | An entry of the slang exchange for a construct outside its schema. It is classified against the construct table: ignored with a note, or an error. | `craft_frontend::CONSTRUCTS` |
| Content digest | A digest of a module that is the same for every module with equal logic, names, ports and children: the body digest of its own rows (references by position in the module, no global IDs) and the content digests of its children in instance order. It only finds candidates; a full compare decides that two modules are equal. | `craft_bit::digest::ModuleDigests` |
| Content id | The BLAKE3 hash that names one tile pyramid, over its grid, die, layers and the directory of its blobs. It is part of the URL of every tile, so an answer never changes. | `sc_tiles::Meta::content_id` |
| Context | The state a command runs with: the database plus an environment of resolved knobs, job, step path, seed and event buffer. | `kernel::Ctx` |
| Correlation endpoint | An endpoint whose late slack the timing correlation compares with OpenSTA and OpenROAD: a flip-flop data pin or an output port that the timer times, matched by name; the slack is the worst of rise and fall. | `xtask-stack/src/timing/correlate.rs` |
| Cover target | A literal of `cover.aig` that is 1 when an output bit of Gold is defined (not x) after step 0. A trace that reaches it shows that the output is not vacuously equivalent. | `craft_model::miter` |
| Critical band | The gates a round of the critical remap starts from: those whose slack is within an epsilon of the worst slack (the epsilon-critical network of Singh et al. 1988). The epsilon is `map.critical_range` times the delay of the worst path, halved for each halving of the worst slack below `map.critical_narrow` times that delay, so it does not move with the clock period while the design fails by far. | `sc_synth::critical_band_ps` |
| Critical zone | The vertices of the timing graph on a path to an endpoint whose setup slack is within a share of the shortest clock period above the worst slack: what one iteration of the joint sizing works on (`opt.sizing.joint_zone_pct`). | `sc_opt::joint` |
| Cut arc | A timing arc that starts a path instead of continuing one, so the timer leaves it out of the levels: the clock-to-output arc of a register and the data-to-output arc of a latch. It is still timed. | `sc_timing::graph::ArcTable::cut` |
| Database unit (DBU) | The integer unit of length in the database. All stored coordinates are integer DBU. | `core::Dbu` |
| Datapath region | A group of Word IR ops, and the Bit IR nodes and netlist instances made from them, kept identifiable so it can be re-lowered. | `db::DpRegionTable` |
| Datapath region tag | The region ID on a Word IR op, Bit IR node or netlist instance. Only a dissolve or a merge of the region removes or changes it, and each gives a note. | `db::InstTable::dp_region` |
| Delay mode | How cell delays are computed: `correlate` (the NLDM tables, extrapolated linearly) or `gain` (the fitted plane at the actual gain, with an ideal buffer tree above the target gain). Knob `timing.delay_calc`. | `sc_timing::delay::DelayMode` |
| Design fact | A named property of a design that a step can rely on, such as `netlist`, `word`, `placed` or `legal`. Recorded in each checkpoint. | `api::Fact` |
| Determinism opt-out | A semantic knob that lets one kernel give up the determinism guarantee. `--hermetic` rejects it. | `api::knob::KnobClass` |
| Deterministic sink | An output with no wall-clock time, progress or host data: `events.jsonl`, `metrics.parquet` and `report/`. | |
| Diagnostic | A typed event with a stable code, severity, step path, epoch, locations and payload. | `api::diag` |
| Die area | The rectangle that bounds the design, in DBU. Optional: a design may have none. | `db::Design::die` |
| Dirty frontier | The vertices of the timing graph whose inputs changed since their values were computed. The readers of the timer propagate from it, level by level, only as far as they need. | `sc_timing::incr` |
| Dirty set | The database records (IDs) and die regions changed by a journal group, or the flag `netlist` for a bulk transaction that may have changed any of them. Incremental engines and the renderer consume it. | `db::Dirty` |
| Early stop | In an incremental update, a vertex whose new values equal the old ones bit for bit marks no neighbour, so the update ends where the change dies out. | `sc_timing::incr` |
| Don't-care value | The result of `word.undef`: optimisation may pick any value, lowering picks the lowest-cost one, ties to 0. | `craft_word::OpKind::Undef` |
| Epoch | The version number published by each commit. Snapshots are identified by epoch. | `db::Epoch` |
| Event | A record in `events.jsonl`: a step start, a diagnostic or a step end, ordered by step, task key and sequence number. | `api::event::Event` |
| Exception state | The part of a timer tag that says which timing exceptions a path is in and how far it is through their `-through` lists. Tags with different states never merge, so an exception applies exactly. | `sc_timing::prop::exc` |
| Extension section | A checkpoint section owned by a crate other than `craft-db`, such as `word.*` or `bit.*`. Its owner is an extension definition that lists the section names and loads the value. | `db::ext::Extension` |
| Fitted delay model | A delay plane per arc and output edge, `d = a + b·h + c·s + e·ln(s)`, with `h` the electrical effort (load over input capacitance) and `s` the input slew, plus the output slew line `s_out = f + g·h`. Fitted at lib build to the table model and used for fast estimation. | `db::library::Fit` |
| Fix-it | A machine-applicable suggestion attached to a diagnostic, expressed as a command with parameters. | `api::diag::FixIt` |
| Fixed cell | A library cell that the RTL instantiates, kept as it is in the Bit IR. Its pins are named by their index in the master. | `craft_bit::CellKind::Fixed` |
| Fixed-point scale | The declared number of fractional bits used to turn floats into integers, so sums do not depend on order. | `kernel::FixedScale` |
| Flatten | Moving the cells of every module instance into the top module with joined names, and recording the instance tree in the design. | `db::flatten` |
| Floorplan block | A hierarchy path with a shape, a position, an orientation of the mirror set, a kind (hard or soft) and a routing policy, stated in a floorplan constraint file; a node belongs to the innermost floorplan block that holds the path of its cluster. | `sc_blocks::Block` |
| Floorplan constraint file | The TOML file (`sc.blocks`) of floorplan blocks, masters, blockages, macro rules and macro arrays that resolve turns into a floorplan part of the placement bundle. | `sc_blocks::Constraints` |
| Flow | A tree of steps: each step reads one input, the previous step's output or the step named by `after`. | `app::Flow` |
| Free value | A bit that the Word IR leaves open (an `undef`, an index past the end, a division by zero and the other cases of the format page). In the Lean export it is a field of the structure `Free`, so a proof holds for every value. | `craft_lean::Interface::free` |
| Flow file | The TOML file that defines a flow. | |
| Footprint class | Cells with the same footprint and pin positions, so one can replace another in place (Liberty `cell_footprint`). | `db::library::Footprint` |
| Gate unit | The delay that one level stands for when a pass before the map reads arrivals as levels: the delay of the smallest usable 2-input AND cell of the library (else the inverter) at the reference load of the step model. | `sc_synth::Decompose::of` |
| Generation tag | A counter attached to IDs that leave the process (Python, RPC, events), so a stale ID fails instead of naming another object. | `core::GenId` |
| Gold | The reference side of an equivalence check: the RTL, read by the own mapping of `fc-rtl`. Its values carry an x mask per bit. | `craft_model::ir` |
| Grain | The default leaf size of a parallel reduction (4096 items), a data partition that does not depend on the thread count. | `kernel::GRAIN` |
| Group | A set of instances that belong together, optionally bound to a region. An instance is in at most one group. | `db::GroupTable` |
| Hang guard | The wall-clock limit of one worker job. Reaching it fails the step and never changes a result. | `worker.hang_guard` |
| Hermetic mode | `--hermetic`: a run that rejects determinism opt-outs and Python hooks, and where a backend fallback becomes the error `KRN0008`, an unknown build id the error `APP0307` and a resume checkpoint from another build the error `APP0605`. Used in CI and Bazel. | |
| Hierarchy record | The extension `hier`: the instance tree of a flatten (path, module, definition, ports, pins, nets), the content-copy links of uniquify (a copy has the content of its origin), the parameter-set links of the frontend (a module of another set of parameters of a definition) and the markers of kept definitions. | `db::HierRecord` |
| High-water mark | The next free ID of a table, which only grows, so IDs are never reused. | `db::HighWater` |
| I/O pin | The physical pin of a top-module port: a layer, a shape relative to its location, the location, an orientation and a placement status. A port can have several. | `db::IoPinTable` |
| I/O cell role | What a library I/O cell is for: signal pad, supply pad, corner, filler, bond pad, bump or break. It comes only from a marker that decides it alone; otherwise the cell lists its candidates. | `craft_db::library::IoRole` |
| Ideal network | The pins that `set_ideal_network` makes ideal: the named ports and pins, the load pins of a net with an ideal driver, and the outputs of combinational cells whose inputs are all ideal, constant or unconnected (at least one ideal); it stops at registers and latches. An arc with both ends in it has delay 0 and slew 0, and its nets have no wire model, and design-rule checks and the cap for high-fanout nets must skip it. `-no_propagate` limits it to the net of the source. Not the ideal clock network. | `sc_timing::cons::ideal` |
| Identity tuple | The tool version (the build id), the CPU architecture, the instruction set level and the worker pins. Together with inputs, semantic knobs and seed, it fixes a run's deterministic outputs. | `app::config::Identity` |
| Impl | The side under check: the netlist or the Word IR. Its values are two-valued; every x source is a free value. | `craft_model::ir` |
| Incremental start | The start of global placement for a placement that was spread before and then changed where it stands (`init = "incremental"`): the fillers fill the whole whitespace and the cells keep their sizes, so the cells in bins that are not over-full stay near where they are and the over-full bins are spread. | `sc_place::gp::Init::Incremental` |
| Inserted cell | A buffer that a design-rule step (the stage `buffer`, the phase `design_rules` of `optimize`) put in: its instance origin is `Repair`, a column of the database that checkpoints, flatten and uniquify keep and a netlist file does not. `remove_buffers` and the repair take such cells out again; netlist cells are never taken out. | `craft_db::InstOrigin` |
| Instance path | A canonical sequence of non-empty instance name segments separated by `/` in the flat form (`Form::Flat`), built and parsed only through `craft_core::hier_name`. Segments may not contain `/`; `Form::Sdc(sep)` parses `set_hierarchy_separator` and `HierPath::display` renders `.`-separated text for messages only. | `craft_core::hier_name::HierPath` |
| Job | A long-running command with a work budget, progress and cancellation. | `kernel::Job` |
| Joint sizing | Discrete gate sizing by Lagrangian relaxation over the critical zone: multipliers on the timing arcs from their slack, each cell the member of its size family with the least weighted delay and area, many cells in one iteration, the best state by the placed timer kept. The pass `size_joint` (`opt.sizing.joint`). | `sc_opt::joint::SizeJoint` |
| Journal | The ordered log of committed operations, grouped by command. Each group stores the forward operations plus the design before and after it. It provides undo/redo, replay and dirty sets. | `db::journal` |
| Journal group | The operations of one committed transaction, undone and redone as a unit. | `db::Group` |
| Kernel | A compute routine behind a trait, with a CPU reference implementation and optional accelerator backends. The one kernel without a CPU reference is the `instantgr` routing engine, which needs a GPU. | `kernel::*` |
| Knob | A typed, documented tuning parameter with range, default and stability tier. | `api::knob` |
| Knob schema | The versioned definition of all knobs: the list of `KnobDef`s. | `api::knob::KnobDef` |
| Late root | An AND gate of the Bit IR that the passes of the stage `logic_opt` may change and that a register data pin, a port or a cell or instance pin reads, whose net misses its required time in the trial map by at least the least miss of the pass `late_cofactor` (two gate units by default); the pass cofactors it on its late signal. | `craft_logic::LateRoot` |
| Layer range | The routing layers a kind of net (signal or clock) is assumed to use: from a lowest to a highest routing layer named by the technology LEF, both included. None is every routing layer for a mean, and the routing layers above the pin layer for the resistance per segment. The knobs `wire.signal_layer_range` and `wire.clock_layer_range`. | `sc_timing::wire::unit_rc::routing_layers` |
| Lean export | The Lean 4 file that `io.write_lean` writes from the Word IR: one namespace per module with `Inputs`, `State`, `Free`, `Outputs` and the functions `outputs`, `next` and `step`. One step is one clock period. | `craft_lean::export` |
| Left-out cell | In the equivalence check: a library cell instance that is not compared because it cannot change a logic value. It has no signal pin, or it is in Impl only and has inputs only and no state. The result counts them. | `craft_model::left_out` |
| Lemma (abstraction) | A clause about an abstracted operator that a wrong model violates. The proof takes it as given, so its tests carry its soundness. | `craft_bv::abstraction` |
| Lib build | The step that compiles Liberty and LEF into a compiled library. | `sc-libbuild` |
| Library set | The compiled libraries a design uses for one corner: the corner name and the libraries in order, each named by its body digest. | `db::LibSet` |
| Limb | A 64-bit word of the value of a bit-vector constant. | `craft_bv::Bv` |
| Literal table | The net of each Bit IR literal and the gate of each cover root, per module, that `map_design` returns with the netlist it writes. The caller turns the literals of a region into the nets that the timer view `sc_timing::Timing` is asked about. | `sc_synth::LitNets` |
| Live attach | Connecting a GUI to a running headless session to follow snapshots and event streams without blocking the engine. | `rpc` |
| Local search (propagation-based) | A search for a model of a bit-vector formula that moves a target value from a false assertion down to a variable through inverse and consistent values of the operators. It can only answer satisfiable and runs with a fixed limit before the circuits. | `craft_bv::sls` |
| Logic optimisation job | The logic between the cut points of one module or datapath region, exported as an AIGER file; the stage `logic_opt` exports the whole module as one job to count its gates. | `craft_bit::aiger::module_job` |
| Machine class | A set of machines that run with the same identity tuple. | |
| Mask number | The mask of multi-patterning a shape is assigned to (LEF `MASK maskNum`), from 1 to the mask count of its layer. A shape without one has no mask, which is not mask 1. | `db::library::Shape` |
| Macro array | The macros under a hierarchy path laid out as islands of rows and columns, relative to their floorplan block or to the die, in a floorplan constraint file. | `sc_blocks::MacroArray` |
| Manifest | The table at the end of a checkpoint that lists every section with one blake3 hash per chunk, and whose own hash in the header identifies the checkpoint content. | `db::checkpoint::Manifest` |
| Metric | A named numeric value recorded per step or per iteration in `metrics.parquet`. | `api::event::Metric` |
| Miter | The sequential circuit that holds Gold and Impl side by side with one bad-state literal per output bit, `!(gold_x \| gold_v == impl)`. It is written as `model.aig` when a run that shows a difference is replayed on it. | `craft_model::miter` |
| Module segment | One module-local net of a flat net, joined to the next segments at the ports of its module and at the pins of its child instances. The segments of a flat net form a tree rooted at the segment of the driver. Ports never move, so a buffer tree is built per segment. | `sc_opt::Segment` |
| Module variant | One Word IR module per distinct definition and parameter values, made by the RTL lowering; instances with equal parameters share it. The first keeps the name of the definition, later ones are named `<def>_<k>` (`craft_core::copy_name`, the one name of a copy of a module) and have a parameter-set link to the definition. Not a copy per instance: that is uniquify, whose copies have the same name form and a content-copy link. | `craft_frontend::lower` |
| Multi-output cell node | A Bit IR node that binds a full adder, half adder or 4:2 compressor to a library cell; its outputs are `cell_out` nodes. | `craft_bit::CellKind` |
| Multiply instantiated block (MIB) | A block used more than once, counted on the definition graph. Every occurrence is one module: a logical edit inside a module with more than one occurrence is refused. A block stays shared through the flow, and the later stages edit and time it once, unless a choice of the step needs a copy for each instance (scan, logical buffering, more than one scenario, no library set, the setup repair of the stage `buffer`, `def_out`, the buffered timing model) or the constraints of the block or the port-time exchange refuse it: then each instance gets a module of its own from `uniquify` stage. | `db::blocks` |
| Non-semantic knob | A knob that cannot change results (threads, budgets, UI, tracing). Stored in `config.local`, never hashed. | |
| NPN class | The set of Boolean functions that negating inputs, permuting inputs and negating the output turn into one another (Burch and Long, 1992). Its canonical form is the smallest truth table of the set. | `sc_synth::matchlib::npn::canonical` |
| Object query | An unresolved selection of design objects in a constraint command, such as `get_ports` with its patterns and flags, or a bare name. The timing step resolves it. | `db::constraints::Query` |
| Occurrence | One instance of a module reached from a top by a path of instances. A module instantiated twice has two occurrences. | `craft_db::occurrence::Occurrences` |
| Ordered commit | Proposals made in parallel and applied in (priority, ID) order; on conflict the lowest key wins and the losers retry in the next round. | `kernel::commit_round` |
| Overflow list | The vertices of one level of the timing graph whose ID lies outside the range of that level: added by a topology edit without a spare slot, or moved to that level by one. A pass runs them after the range. | `sc_timing::Graph::overflow` |
| Packed library | The timing data of a library set in flat arrays: all table axes and values in one `f64` array, and the cells, pins and arcs as plain records in `LibCellId` and `.sclib` arc order. | `sc_timing::delay::PackedLib` |
| Parasitics estimator | The store that turns the description of a net given by the timer (`NetSpec`: pins in sink order with locations, sink capacitances, unit RC class) into its wire model: Steiner tree, RC tree, pi model and Elmore delays. It keeps one entry per net, keyed by the root database net with the fingerprint of the spec it was built with, and cursors on the database and the placement; its sync only marks nets (`dirty_since`), and a timer asks it for the models of the nets it marks. It reads nothing from the graph, the constraints or the netlist source. | `sc_timing::para::Estimator` |
| Placement bundle | A placement problem and its result as three parts (netlist, floorplan, result), each a directory with a JSON manifest and raw little-endian column files named by their blake3 hash; a part is named by the hash of its manifest. | `sc_bundle` |
| Placement model | The engine-private view of a snapshot that placement works on: objects with sizes, the net hypergraph with pin offsets from the lower-left corner of each object, and the row segments. Built per command. | `place::PlaceModel` |
| Placement overlay | Die, rows, I/O pins and instance positions that live beside a design and never in it, so a trial placement changes no epoch and sets no `placed` fact. Made for one generation of a design. | `craft_db::PlacementOverlay` |
| Placement view | A source of instance positions and I/O pins with an ID, a version that only goes up and a bounded log of the instances that moved (`moved_since`); `None` tells the reader the log no longer reaches back and it derives again. A rollback of the design never lowers it. A reader's cursor is the ID and the version. The placement overlay and the committed placement of a snapshot (`DesignPlacement`) are views. | `craft_db::PlacementView` |
| Polynomial normal form | Sums, products, complements and shifts by a constant written as a polynomial over atoms with coefficients modulo 2^w, so that equal terms have equal forms. | `craft_bv::normalize` |
| Port | A connection point of a module, with a name, an optional bit index, a direction and the net inside the module. Ports of a module in ascending ID order are the positional connection order. | `db::PortTable` |
| Proof engine | The untrusted engine that decides claims about small AND/XOR graphs by SAT sweeping. It answers proved, refuted with an assignment, or open. | `craft_prove::prove` |
| Provenance | Where a knob default comes from: `literature:<citation>`, `measured:<benchmark>` or `proposed`. | `api::knob::Provenance` |
| Refinement semantics | The meaning of an equivalence verdict: Impl must equal Gold wherever Gold is defined, and may take any value where Gold is x. | `craft_model::miter` |
| Region | A named set of rectangles: a fence, a guide, an inclusive region (members inside, other cells allowed) or a plain region. Groups can be bound to a region. | `db::RegionTable` |
| Register map | What stands for each register bit of Gold in a state of Impl: a flop, its complement or a constant. It comes from names, the equivalence record and samples; each entry is a guess that the claim of its bit proves. | `fc_equiv::cones` |
| Registry | The single table of all commands (interface in `api`, the table in `app`), from which the CLI, Python bindings, RPC/MCP tools, GUI menus and docs are generated. | `app::Registry` |
| Repair round | A round of the phase `restructure` of `optimize` after its rounds of covers: the design-rule repair and the setup repair run again on the design as it is, judged like a round of covers, at most `opt.restructure.repair_rounds` times. With `opt.restructure.repair_rebuffer` it first builds the buffer trees of the roots below slack 0 again. | `sc_opt::restructure::RepairRound` |
| Resident view | A view kept in device memory across iterations and updated from dirty sets. | `kernel::Resident` |
| Retention budget | The memory limit shared by held epochs and undo history. It evicts only unpinned epochs and undo history; pinned epochs are never freed, and exceeding the limit because of pins gives a diagnostic. | |
| Root | A named host directory of `read` (`NAME=DIR`). A file under it has the logical path `NAME/<path relative to DIR>`, so no host directory is stored. | `sc_app` `read` |
| Route segment | A straight, horizontal or vertical wire piece of one net on one layer, with a width. | `db::SegTable` |
| Row | A line of placement sites with a name, a site name, an origin, an orientation, a site count and a step. A vertical row has a step with X equal to 0. | `db::RowTable` |
| Row segment | A run of sites of one row that is free of fixed objects and hard placement blockages, starting and ending on a site. | `place::Segment` |
| RTL sources | The source and header texts with their include directories, defines and compilation-unit mode, stored in the design as the extension `rtl`. | `craft_frontend::rtl::Rtl` |
| Run directory | The output directory of one run: `config.lock`, `config.local`, `checkpoints/`, `events.jsonl`, `metrics.parquet`, `report/`. Profiling traces go next to it, not inside. | |
| SAT solver | An engine behind the `SatSolver` trait: clauses added once, many solves under assumptions. A call gives a model, a core of assumptions, or an exhausted result. | `craft_sat::SatSolver` |
| Scenario | A corner and a mode analysed together. M1a has one, `Scenario(0)`. | `sc_timing::Scenario` |
| Scope | One expanded module instance of a flatten, or a level that the synthesis kept inside a module; a row of the scope table of the design. A flat cell or net belongs to the scope its `scope` column says, never to one found by reading its name. | `db::ScopeTable`, `db::TopScopes` |
| Scope state | What the hierarchy record holds of the border of a scope: kept (its ports, pins and nets are listed, so it can be written back as a module) or dissolved (the inline took it out of the body, and only the boundary buffers of the pins a constraint named are left). The top is always kept. | `db::hierarchy::ScopeState` |
| ScWord | The Lake package of the Lean export: one Lean definition per Word IR op, the trusted meaning of the ops, and the simp set `sc_ops`. | `crates/craft-lean/lean` |
| Serial adder | The ripple adder: the adder whose prefix graph is the serial one, so the carry passes one position after the other. After the map it is a carry chain of one full adder cell a bit. The catalogue, the reports and `datapath.force` name it `ripple`. | `sc_synth::prefix::AdderArch::Ripple` |
| Section | One column stored in a checkpoint as an aligned little-endian plain array. | `db::checkpoint::SectionEntry` |
| Section registry | The list of extension definitions a build reads. A checkpoint section that is neither a core section nor listed by a registered extension is an error. | `db::ext::SectionRegistry` |
| Self-check | A check of our own work inside a synthesis pass, by simulation on random patterns and SAT sweeping of the cut points. Never the sign-off verdict, which comes from an external tool. | `sc_check::check_comb` |
| Semantic knob | A knob that can change results. Recorded in `config.lock` and in the checkpoint hash. | |
| Session | An open design with its single writer, its snapshots and its job system. | `app::Session` |
| Setup edge, hold edge | The capture edge a launch edge is checked against. The setup edge is the nearest capture edge strictly after the launch edge, taking the tightest launch edge over the least common period of the two clocks; the hold edge is the setup edge minus one capture period. A falling-edge register captures on the falling edge. This is the timer's own rule (see `timing-engine`). | `sc_timing::checks::relation` |
| Severity policy | The per-code setting `allow`, `warn` or `deny` that drops or changes warnings and notes; errors stay errors. | `app::Policy` |
| Slang exchange | The versioned canonical JSON that the slang worker writes: the elaborated design in flat tables, with construct records for anything outside the schema. | `craft_frontend::exchange` |
| Slang worker | The pinned C++ binary `sc-slang-worker` that elaborates a request bundle with slang and writes a slang exchange. It is built by nix from slang v12.1 and run only as a worker process. | `workers/slang` |
| Slew threshold | The fractions of the supply swing between which a Liberty slew is measured: lower (default 20 percent) and upper (default 80 percent), for rise and fall. The library stores them with the input and output delay thresholds and the slew derate (`db::library::Thresholds`). | `db::library::Thresholds` |
| Snapshot | An immutable, consistent read view of the database at one epoch. | `db::Snapshot` |
| Spare slot | A vertex ID at the end of a level range of the timing graph that holds no pin, for a vertex a topology edit adds (`timing.level_spare`). | `sc_timing::Graph::free` |
| Source units | The time and capacitance units of the Liberty source, stored in ps and fF in the library. | `db::library::SourceUnits` |
| Stability tier | Whether a knob or command is `stable` or `experimental`. | |
| State key | The Session database counter, the database generation and the epoch a command is issued against. A command issued against another state is refused as stale. | `session::StateKey` |
| Step | A node in a flow: a command, knob overrides and an enable switch, with checkpoint inputs and outputs. | `app::Step` |
| Shallow tree | The other tree of the wire estimate (`timing.estimate_tree = shallow`) and the tree of the global router topology and of the clock tree builders: FLUTE up to `timing.pd_degree` pins and a Prim-Dijkstra tree above, which shortens the paths from the driver to far sinks and costs length. | `sc_timing::wire::pd_knobs` |
| Strip bound | The wire estimate of a high-fanout net without a tree: the strip tree over the bounding box of its pins (lines across the box, one trunk, a stub from each sink to its nearest line), whose length and lumped load lie at or above those of the minimum rectilinear Steiner tree and whose Elmore delays bound those of the strip tree itself, at a cost linear in the pins. A parasitics estimator made with a terminal bound gives it to every net with at least that many load terminals. | `sc_timing::para::bounded_wire` |
| Step contract | The design facts a command requires, provides and invalidates. `prepare` checks them across the flow before any step runs. | `api::command::CommandMeta` |
| Step path | The dotted name of a step, such as `place.global.initial`. | |
| Step store | Where the runner keeps each step's output design, so later steps and resumed runs can start from it. | `app::StepStore` |
| Synthetic library | A library made from a Bookshelf input: geometry only, unit delays. | `db::library` |
| Tag | The launch clock, edge and exception state carried with an arrival in the timer. | `sc_timing::TagId` |
| Tag levels | Per tag of the timer, the number of vertices that hold it at each level. The lowest level is the first level of the tag, which the order of the tag IDs follows; an edit moves counts instead of scanning the tag slots. | `sc_timing::incr::tag_levels` |
| Task key | The stable key of a parallel work item, used for ordering and random streams. | `api::event::TaskKey` (re-exported as `kernel::TaskKey`) |
| Tie cell | A library cell with no signal input and an output that is constant 0 or constant 1. `ties` stage moves each load of a constant net onto one; a cell with a constant 0 and a constant 1 output can serve both values of a module. | `app::synth::tie` |
| Fed latch | A latch whose data pin an output of a latch reaches through arcs that are neither cut nor checks. The borrow of a latch that is not fed follows from the arrivals at its data pin alone, so the timer settles it after an edit without the rounds of the iteration. | `sc_timing::incr::latch_reach` |
| Tile pyramid | The tiles a placed and routed design is drawn from at every zoom level, built once per checkpoint and stored in one `.sctiles` file. | `sc_tiles::Archive` |
| Time borrowing | A latch whose data arrives after its opening edge passes it on at that arrival, taking time from the next stage, up to the closing edge less setup and uncertainty. The timer finds the borrows by an iteration of forward passes. | `sc_timing::checks::latch` |
| Timer | The owner of a timing graph, its resolved constraints and the values of one scenario. A full update runs the forward pass (arrival and slew) and the backward pass (required time); a sync with the database marks a dirty frontier instead, and reads propagate from it; reads give slack, arrival, required time and slew. | `sc_timing::Timer` |
| Timing exception | A constraint that changes the check of some paths: a false path (no check), a maximum delay (the setup edge is the launch edge plus a value) or a multicycle path (the check edge moves by whole periods). The paths are named by `-from`, `-through` and `-to` lists. | `sc_timing::cons::Exception` |
| Timing graph | The graph the timer propagates over: pins are vertices, cell, net and check arcs are edges, and vertices are numbered by level. | `sc_timing::Graph` |
| Timing view | What synthesis reads timing through: boundary times of a region and slack per net and instance of a mapped netlist, from the netlist timer in the gain regime. | `sc_timing::Timing` |
| Timing source | What the timer reads a design through: flat pins, nets and cells in its own ID order, name lookup for constraints and pin locations. The netlist in the database is one; a test source is another. | `sc_timing::TimingSource` |
| Tombstone | The marker left in a table row when an object is deleted. IDs are never reused. | |
| Top module | The module a netlist is rooted at; at most one per design. | `db::Design::top` |
| Topology edit | A change of the flat netlist that the timer patches into its graph in place, in any module of a uniquified design: instances of plain combinational cells added or removed (a buffer insertion or removal), nets added, pins connected otherwise, and pins of module instances connected otherwise, which split and join flat nets across the hierarchy. | `sc_timing::incr::dirty::Topo` |
| Track | A pattern of parallel routing lines on one layer: a direction, a start, a count and a step. | `db::TrackTable` |
| Transaction (Txn) | The writer's pending set of changes. Committing it publishes a new epoch and one journal group. | `db::Txn` |
| Trial map | A map of the Bit IR into a fork of the database, with the timing remap of the flow, timed with the step model and the constraints of the design: a pass before the map (`datapath`, `late_cofactor`) reads its times and drops it. | `sc_opt::trial_map` |
| Tri-state port node | A Bit IR node that binds an output port driver, its enable and its data to a library tri-state or pad cell. Optimisation does not look inside it. | `craft_bit::TriId` |
| Unconstrained endpoint | An endpoint with no capture clock (`TIM0501`), that no launch reaches (`TIM0505`), that only constant nets reach (`TIM0275`) or that only clocks of other clock groups than its capture clocks reach (`TIM0510`). It has no slack and never enters the worst or total negative slack. | `sc_timing::Timer::is_constrained` |
| Uniquify | Copying shared modules so that every module reached from the top has exactly one instance. The instance with the lowest ID keeps the original. | `db::uniquify` |
| Unroll limit | The most loop iterations, and the most inlined subroutine calls, that the lowering of one procedure makes (`frontend.unroll_limit`). A procedure above it is an error. | `craft_frontend::lower::LowerOptions` |
| Untimed slew | The slew the design-rule check gives a pin from a source no launch reaches (an input port without an input delay, a register or latch behind one), or a larger one than the timer's where such a slew meets it. The timer's arrivals do not use it. | `sc_timing::prop::untimed` |
| Usable cell | A library cell that synthesis may choose: its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name. | `sc_synth::usable` |
| View | An immutable struct-of-arrays export of a snapshot, cut to what one kernel needs. | `kernel::View` |
| Witness | A circuit that holds an inductive invariant and proves the safety properties of a model when certifaiger or the split checker accepts it (tests only), or the AIGER text of a trace. | `fc_cert::check` |
| Word IR | The word-level representation: ops after CIRCT semantics with signedness on the ops, `undef`, `tristate`, registers, latches and clock gates, with hierarchy kept. It has no memory op and no 4-state values. | `craft_word::WordIr` |
| Word IR golden | The frozen copy of the Word IR (`word.golden`) that `elaborate` sets with `word`, in the same transaction. No other command writes it, and every edit method refuses it. Later results are checked against it. | `craft_word::WORD_GOLDEN` |
| Work unit | The counted amount of work used for budgets and cancellation instead of wall-clock time. | `kernel::Job::charge` |
| Worker | An external binary that runs one job per process, such as slang, ABC, mockturtle or CaDiCaL. | `craft_worker` |
| Worker pin | A worker's path, version and blake3 digest from the worker manifest. Part of the identity. | `craft_worker::WorkerPin` |

## Domain terms

| Term | Definition | Code |
|---|---|---|
| Abacus | A row-based legalisation algorithm that takes cells in x order, tries each one in nearby rows and places each row optimally by merging clusters, minimising quadratic displacement (Spindler et al., 2008). | `sc_place::lg` |
| Adjacent cut | A cut of a layer closer to another cut of the same layer than the `WITHIN` distance of an `ADJACENTCUTS` rule; a cut with enough of them asks a larger spacing (LEF/DEF 5.8). | `sc_drc::adjacent` |
| AIG | And-inverter graph: a logic network of two-input ANDs and inverted edges. | |
| Always-on | A cell, pin or supply that stays powered while the power domain around it is switched off, so it can hold or pass a signal in the off state. | |
| Arrival time, required time | The latest (or earliest) time a signal reaches a pin, and the time by which it must arrive. | |
| BI1S | Batched Iterated 1-Steiner: a heuristic that adds Hanan grid points to a net while they shorten its minimum spanning tree (Kahng and Robins, 1992). It is the length oracle for FLUTE. | `sc_steiner::bi1s` |
| Capture | The step of a scan test where the flops take their functional next state for one clock, so the logic between them is tested. It follows a shift. | |
| Ceff | Effective capacitance: the single capacitance that makes a gate model produce the same output waveform as its RC load. We solve it with the Thevenin gate model of Dartu, Menezes and Pileggi (1996) on the pi model of the net. | `sc_timing::wire::ceff` |
| Clock group | A list of clocks in a `set_clock_groups`. No path between clocks of two different groups of one command is timed, for the asynchronous and both exclusive kinds. | |
| Clock tree record | The extension `ctree` of a design: the clock trees with the role, parent, place and routing rule of each node, and the user data of clock tree synthesis. | `sc_ctree::record` |
| Complemented edge | An edge that inverts the signal it carries, written as the low bit of a literal. | `craft_bit::Lit` |
| CSR | Compressed sparse row: an offsets array plus an index array, used for adjacency such as net→pins. | `db::csr::Csr` |
| CTS | Clock tree synthesis. | |
| Cut | A set of nodes that separates a logic node from the primary inputs. Mapping covers the network with cuts. | `craft_logic::cut` |
| DEF | Design Exchange Format: placed and routed design data. | |
| Design rule | A limit on a pin: the slew at it (max transition), the load a driver sees (max capacitance) or the fanout load of a driver (max fanout). The limit is the tighter of the SDC limit and the Liberty limit. Checked by `timing.drc`. | `sc_timing::drc` |
| DME | Deferred-merge embedding: a zero- or bounded-skew clock-tree construction method. Bottom up, each merge keeps the merging region of all points that balance its two subtrees; top down, each region is reduced to its point nearest the parent. | `sc_cts::dme` |
| Don't care | An input pattern on which the value of a logic node does not matter: no output sees the node on it (observability), or the logic below the node never produces it (satisfiability). A node may take another function that differs only on its don't cares. | `craft_logic::dc_resub` |
| Drive class | The repeater cell whose output resistance is nearest that of a net's driver: the row of the buffered-net model its first segment is read from. | `sc_buffer::buffered` |
| Driving-point waveform | The voltage at the output pin of a gate that drives an RC load: in the Ceff model, the ramp of the Thevenin gate model behind its resistance into the pi model. The driver slew scales the table slew at `Ceff` by its slew over that of the same ramp on `Ceff`. | `sc_timing::wire::ceff` |
| Elmore delay | The first moment of the impulse response of a node of an RC tree, `sum_k R_ki C_k`; the time constant of its one-pole approximation. | `sc_timing::wire::elmore` |
| Endpoint | A timing path end: a register data pin or a primary output. | |
| FFT density | Placement density modelled as an electrostatic field and solved with fast Fourier transforms (ePlace family). | `sc_place::gp::density` |
| FLUTE | A lookup-table rectilinear Steiner tree algorithm (Chu and Wong, 2008): optimal up to degree 9, with net breaking above. | `sc_steiner::flute` |
| GBA / PBA | Graph-based analysis (worst arrival and slew merged per pin) versus path-based analysis (each path re-timed with its own slews). | |
| GCell | A cell of the global-routing grid, with per-layer track capacity. | |
| Generalised select transform | A node on a late path rebuilt as a select on its late input between its two cofactors, both built from the other inputs, so the late input passes two gates whatever the depth at which it entered (Berman et al. 1990). | `craft_logic::cofactor` |
| Generated clock | A clock derived from a master clock (`create_generated_clock`): its edges are edges of the master as its source pin sees it, divided, multiplied or picked by number, optionally inverted; its latency adds the source latency of the master. | |
| Hanan grid | The grid of the horizontal and vertical lines through the pins of a net. An optimal rectilinear Steiner tree needs branch points on it only. | `sc_steiner::bi1s` |
| HPWL | Half-perimeter wirelength: the half-perimeter of a net's bounding box. A net with fewer than two pins has length 0. The ISPD 2005 contest script computes it in floating Bookshelf units; `place::hpwl` keeps every coordinate doubled in 64-bit integers, so a pin on a half unit is exact. | `sc_place::hpwl` |
| Isolation | A cell that clamps a signal that leaves a switched-off power domain to a fixed value (0, 1 or the latched value), so the domains it feeds see a defined level. | |
| LEF | Library Exchange Format: technology layers and abstract cell geometry. | |
| Legalisation | Snapping a global placement to rows and sites without overlap. | `sc_place::lg` |
| Level clustering | A clock tree built level by level: sinks clustered under electrical limits, each cluster driven by one buffer, the buffers clustered again up to the root (Han, Kahng, Li, 2020); in `cts.build` each cluster is a DME subtree. | `sc_cts::LevelCluster` |
| Level shifter | A cell that converts a signal from the voltage of one supply to the voltage of another. | |
| Liberty | The text format for cell timing, power and function characterisation (`.lib`). | |
| Lockup latch | A latch between two scan flops on different clocks or clock edges. It holds the shifted value for half a clock, so a skew between the two clocks cannot lose or repeat a bit. | |
| Logical effort | A delay model `d = p + g·h` (parasitic delay plus logical effort times electrical effort, Sutherland and Sproull). Our fitted delay model uses its linear form per timing arc. | |
| Macro | A placeable object taller than a row. A placed macro sits on whole rows and sites, and row legalisation keeps it as an obstacle. | |
| Merging region | The points of a subtree's root that keep the subtree balanced: a Manhattan arc, a rectangle in the rotated coordinates `x + y`, `x - y`. | `sc_cts::Trr` |
| MIG | Majority-inverter graph. | |
| Minimum-length tree | The tree of the wire estimate before routing by default (`timing.estimate_tree = min_length`): a FLUTE tree at every net degree, the shortest tree the builder finds. | `sc_steiner::SteinerKnobs::min_length` |
| Mixed-size placement | Global placement of standard cells and movable macros together (mGP), macro legalisation by simulated annealing (mLG), then global placement of the standard cells with the macros fixed (cGP), after ePlace-MS (Lu et al., 2015). | `sc_place::mixed` |
| Nesterov's method | An accelerated gradient method used by modern analytic placers. | `sc_place::gp::nesterov` |
| Net breaking | FLUTE's way to solve a net with more than 9 pins: it splits the net at a pin or at a corner point into two smaller nets, solves them and joins the trees. | `sc_steiner::flute` |
| Net criticality | The ratio of the slack at the driver of a net to the worst slack of the design, zero for a net with a non-negative slack and when the worst slack is not negative (DREAMPlace 4.0). The timing-driven weights of global placement grow with it. | `sc_place::weights::criticality` |
| Net weight | The factor of a net in the wirelength term of global placement. Timing-driven placement raises it for critical nets; it is never below 1. | `sc_place::NetWeigher` |
| NLDM | Non-linear delay model: Liberty lookup tables of delay and slew against input slew and load. | `sc_timing::delay::nldm` |
| Path class | The kind of endpoints a summary row counts: register to register, input to register, register to output, input to output. An endpoint is counted in every class it has a path in, with its worst slack there. | `sc_timing::path::PathClass` |
| Path group | A set of paths reported together with one worst slack. Today the group is the capture clock. | `sc_timing::path::PathGroup` |
| Patience | The passes a phase of the setup repair may make without improving its best state (the worst slack, then the total negative slack, then the total below the margin) before it stops: the stop of a local search after a number of iterations without an improvement of its best solution. `opt.repair_timing.patience`. | `sc_opt::engine::StopRule` |
| PDK | Process design kit. | |
| Pi model | A reduced load of a net: a capacitor `C2` at the driver, a resistor `R` and a capacitor `C1` behind it, matching the first three terms of the driving-point admittance (O'Brien and Savarino, 1989). | `sc_timing::wire::pi` |
| Power domain | A set of instances treated as one group for power management; they usually share a primary supply set. UPF `create_power_domain` makes one. | |
| Power state | A named state of a supply set, power domain or group, defined by an expression over supply states or logic. | |
| Power switch | A cell or a set of cells that connects an input supply to an output supply under a control port, so a supply net can be switched off. | |
| POWV, POST | A potentially optimal wirelength vector of a FLUTE group of nets with the same relative pin positions, and the potentially optimal Steiner tree that gives it. | `sc_steiner::lut` |
| Prim-Dijkstra | A spanning tree that adds the pin and tree node that minimise `alpha * path length + distance`: Prim's tree at `alpha = 0`, Dijkstra's shortest-path tree at `alpha = 1`. | `sc_steiner` |
| Propagated clock | A clock whose latency at a clock pin is the delay of its network (buffers, inverters, gates and wires) from its source, with the slew the network gives, instead of the latency of the constraints; `set_propagated_clock` or `timing.clocks = propagated` (the default `auto` takes it once the design has a clock tree record). An ideal clock has the latency of the constraints and slew 0. | `sc_timing::prop::clock` |
| Retention | The keeping of the value of a register while its power domain is off, in a cell with a backup supply, and its restore when the domain is on again. | |
| Scan cell | A flop with a multiplexer in front of its data input: it takes the functional data, or the scan in value when scan enable is active. | |
| Scan chain | Scan cells connected in a row, the scan out of each one to the scan in of the next, so a test can shift values into and out of the flops. | |
| Scan DEF | The `SCANCHAINS` section of a DEF file: the order of the scan cells of each chain and the pins where it starts and ends. | |
| Scan enable | The signal that selects the scan in value of a scan cell instead of its functional data. It is active while a chain shifts. | |
| SDC | Constraint format for clocks, I/O delays and exceptions. It uses Tcl syntax, but we parse it as data. | |
| Shallow embedding | A circuit written as functions of the proof assistant itself, so that a proof rewrites and decides its terms directly, not the syntax tree of an interpreter. The Lean export is one. | `craft_lean::export` |
| Shift | The step of a scan test where a chain moves its values one cell on each clock, with scan enable active. | |
| Slack, WNS, TNS | Required minus arrival time for setup (arrival minus required for hold); the worst negative slack; the total of negative slacks over endpoints. | |
| SOP balancing | A delay optimisation of an AND network: the function of a cut of a node is written as a sum of products, each product is built as an AND tree and the sum as an OR tree with the two earliest inputs first, and the node takes the cut that makes it earliest. | `craft_logic::sop_balance` |
| Steiner tree | A minimum interconnect tree that may add branch points; used to estimate wirelength. | `sc_steiner` |
| STIL | Standard Test Interface Language (IEEE 1450): a text format for the signals, scan structures and procedures of a test. | `sc_dft::stil` |
| Supply net | A net that carries a supply voltage; it connects supply ports and the supply pins of cells. | |
| Supply set | A bundle of supply nets with named functions (power, ground, bias), made by `create_supply_set` and used as the supply of a power domain or a strategy. | |
| Tapping point | The point on the wire between two merged subtrees that gives both the same Elmore delay (Tsay, 1993); outside the wire, a detour lengthens the wire to the faster side. | `sc_cts::merge::split` |
| Test mode | A state of the design, held by a port, in which test logic is active and some functional paths are blocked. | |
| Unit RC | The resistance and capacitance per micron of the horizontal and of the vertical wires of a net, which the wire model applies to every tree edge: a mean over the routing layers in use (the layer range), an explicit value, a kit table by net length, or, for the resistance of signal wires, the rate of one layer per direction (resistance per segment). | `sc_timing::wire::unit_rc` |
| Resistance per segment | The resistance of a signal wire of the estimate before routing, from the layers of the library: each segment (a straight run of the Steiner tree between bends and branch points) has the resistance per micron of the lowest horizontal or vertical routing layer in use times its length, and a path pays a via stack where it changes layer or reaches a pin. | `sc_timing::wire::unit_rc::segment_r`, `sc_timing::wire::elmore::RcTree::build` |
| Via stack | The vias between two routing layers of the wire estimate, one cut of every cut layer between them, as one resistance: from the pin layer (the lowest routing layer) to the layer of a direction, and between the layers of the two directions. | `sc_timing::wire::unit_rc::Vias` |
| Pin layer | The lowest routing layer of the library, which the wire estimate and the routing estimate take every pin on. | `sc_timing::wire::unit_rc::segment_r` |
| Detour factor | The routed length of a signal net over the length of its minimum Steiner tree, by the number of sinks of the net, fitted per kit on routed designs. The wire estimate multiplies the Steiner length of a data net by it before the length becomes resistance and capacitance; clock nets never take it. | `sc_timing::wire::detour` |
| Extraction tables | The OpenRCX pattern tables of a technology (a rules file): the capacitance and resistance rows by metal, context, width and spacing. They are RC technology data of the kit, given to `lib.build` as `rcx_rules` and stored in the library. | `craft_rcx_rules::Rules`, `craft_db::library::Library::rcx_rules` |
| Neighbourhood model | A source of wire resistance and capacitance that is asked for a piece of wire with both neighbours and the crossing wires below and above at once, and gives the coupling to each of them. The extraction tables look up each side alone and are not one. | `sc_extract::WireModel` |
| Interconnect model file | One file with the wire data of a technology for all its corners: the shapes and the resistance of wires and vias, and the capacitance of solved patterns, with the source and the licence of the data. The reference rule turns it into the capacitance and resistance of a piece of wire. | `craft_rcmodel::Kit`, `craft_rcmodel::rule::Rule` |
| Wire model of a library | The neighbourhood model of a corner at a temperature that a compiled library stores, with the layer names and the track fill of the build. It is the one source of wire resistance and capacitance of that library. | `craft_db::library::RcModel` |
| Expected wire rate | The capacitance per um that a wire of a layer has in expectation in a tile before detailed routing: the rows of the extraction tables averaged over the spacing to the nearest neighbour on each side and the metal above and below, which come from the fill of the tracks (neighbours are occupied independently, so the spacing follows a geometric law). It is the model of the net sum over a stored global route. | `craft_rcx_rules::Expect`, `sc_grid::rates::RateField` |
| Track fill | The share of the tracks of a layer in a tile that are occupied: by signal wires (the demand of the stored global route over the tracks) and by supply wiring and blockages (the tracks taken out of the open layer). | `sc_route::wire_model::occupancy` |
| Wire density | The um of wire per square um around a placed net, read from a RUDY map of the placed signal nets over the box of the pins of the net. The wire estimate adds `wire.signal_c_slope_ff` times it to the capacitance per um of a signal net; the map is made when the timer is built and kept. | `sc_timing::para::density` |
| Useful skew | Deliberately skewing clock arrivals to borrow time between pipeline stages. | |
| Utilisation | The sum of the cell instance areas over the core area; `floorplan.init` sizes the core from it. | `sc_floorplan::init` |
| Critical window | The window above the worst slack in which the setup repair works while the worst slack is below the margin: an endpoint other than the one that follows the worst endpoint is repaired only up to it, since the achieved period is set by the worst slack; a share of the shortest clock period, `opt.repair_timing.crit_window_pct`. | `sc_opt::engine::goal_of` |
| WNS band | The band below the highest worst slack of a phase of the setup repair in which a pass is also kept when it raises the total negative slack, so a stuck worst endpoint does not block the repair of the others; a share of the shortest clock period, `opt.repair_timing.wns_band_pct`. | `sc_opt::engine::better` |
| Weighted-average wirelength | A smooth approximation of HPWL used for gradient-based placement (Hsu et al., 2011). | `sc_place::gp::wa` |
| XAG | XOR-and graph. | the stored Bit IR (`craft_logic::BitNet`) |

## Standards and formats

| Term | Definition |
|---|---|
| AIGER | The And-Inverter Graph exchange format, in an ASCII form (`aag`) and a binary form (`aig`), version 1.9; the worker exchange format. |
| Apache Arrow / Parquet | Columnar in-memory and on-disk data formats, used for queries, reports and metrics. |
| JSON Schema | The schema language (draft 2020-12) used for command parameters and the knob schema. |
| JSON-RPC | The request/response protocol of the control channel. |
| LSP | Language Server Protocol, used for editor diagnostics on RTL, flow and knob files. |
| MCP | Model Context Protocol, which exposes commands to AI agents. |
| OTLP | The OpenTelemetry protocol, an optional export for spans and metrics. |
| SARIF | Static Analysis Results Interchange Format, an export format for diagnostics. |
| Tracy | Frame and zone profiler with live attach; our primary profiler. |
| UPF | Unified Power Format, IEEE Std 1801: the text format, written as Tcl, that states power intent: domains, supplies, states and the cells that protect the signals between domains. |
