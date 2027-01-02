//! The knob sets of the synthesis commands.
//!
//! `SynthKnobs`, `MapKnobs`, `CheckKnobs` and `SatKnobs` are registered by `sc-app`, because the
//! synthesis and the optimisation commands both read them. The other sets are registered by
//! `sc-cmd-synth`.

use std::collections::BTreeMap;

pub use craft_kernel::{RunSelfCheck, self_check_on};

craft_api::knobs! {
    /// Knobs shared by every synthesis pass.
    pub struct SynthKnobs in "synth" {
        /// The number of random patterns of the self-check. The first two are all zeros and
        /// all ones. More patterns find more faults and cost more work units.
        self_check_patterns: i64 = 64, range(2, 1_000_000), proposed, experimental, semantic;
        /// Library cells that synthesis must not choose, as name patterns on top of the
        /// Liberty `dont_use` flag: `*` stands for any run of characters, `?` for one
        /// character and `\` makes the next character plain. A pattern matches the whole cell
        /// name; an empty pattern or one that ends in `\` is `SYN0303`. A cell that the RTL
        /// instantiates by name stays and is noted (`SYN0302`). The default is the empty list:
        /// only the Liberty flag keeps a cell out.
        dont_use: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// Find the registers that only hold their reset value and make them constants
        /// (the stage `dce`), reading the reset ports of `equiv.resets` and the clock of
        /// `equiv.clock`. Without a listed reset port nothing is found (`SYN0903`). Off: neither
        /// The stage `dce` nor `synth.check` runs the hold step. `synth.check` proves the
        /// registers the pass replaced.
        seq_constprop: bool = true, any, proposed, experimental, semantic;
        /// Find the flops that stay at one constant and the flops that stay equal to or the
        /// complement of another flop, by simulation and induction, and replace them
        /// (the stage `dce`, after the hold step). Each relation is proved by induction
        /// and must also hold at the end of the reset phase (`equiv.reset_steps` steps from any
        /// start, resets active) on the circuit as the lowering made it, so a flop that only
        /// holds a free start is no constant. The pass records every relation it applies;
        /// `synth.check` proves that record, with no search of its own (design page
        /// `register-correspondence`). On by default. Off: neither the stage `dce` nor
        /// `synth.check` runs the step.
        scorr: bool = true, any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// The ports of the top that equivalence checking and the stage `dce` read.
    pub struct EquivPortKnobs in "equiv" {
        /// The clocks of the run: `["none"]` for a design without a register, or a port of the
        /// top module and an edge, `["clk_i", "posedge"]`. With several clocks the list has a pair for each
        /// edge that a register uses, `["clk_a", "posedge", "clk_b", "posedge", "clk_b", "negedge"]`, and
        /// the check is for every order of the edges. The default is the empty list: an equivalence command
        /// takes the ports of `create_clock` in the constraints then, and is an error without one.
        /// The stage `dce` reads the knob only, and a list of several clocks as none.
        clock: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The reset ports and their active levels, `high` or `low`. The reset ports are
        /// active in the steps of the reset phase (`reset_steps`) and free after it. The default is the empty table: the
        /// design has no reset port.
        resets: BTreeMap<String, String> = BTreeMap::<String, String>::new(), one_of("high", "low"), proposed, experimental, semantic;
        /// The steps of the reset phase: the resets are held active in them and the outputs
        /// are compared after them. With several clocks each edge of each clock comes at least that
        /// often, in any order. 0 forces no reset and compares from the first step. The
        /// register correspondence holds its relations from this step on (its base case).
        reset_steps: i64 = 1, range(0, 100_000), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the datapath lowering.
    pub struct DatapathKnobs in "datapath" {
        /// Whether lowering opens a region for each `onehot_mux` that is marked as the
        /// read of an array, with the row selects and the data bits as
        /// boundary signals, so that logic optimisation keeps its row grouping. Off: the read is
        /// ordinary logic.
        array_marks: bool = true, any, proposed, experimental, semantic;
        /// Whether the stage `datapath` chooses the architecture of every adder region of the Bit IR
        /// from the arrival and required times of a trial map. Off: every adder stays the
        /// Brent-Kung adder of the lowering and the step changes nothing.
        select: bool = true, any, proposed, experimental, semantic;
        /// Whether the pass `tree_arrival` of the stage `datapath` builds the counter tree of
        /// every sum region again from the arrival times of its bits in a trial map (the three
        /// greedy choices of the Three Dimensional Method, Oklobdzija, Villeger and Liu 1996;
        /// Stelling et al. 1998), before the choice of the adder architecture. Off: every
        /// counter tree stays the Dadda tree of the lowering and the pass changes nothing.
        tree: bool = false, any, proposed, experimental, semantic;
        /// The most candidate architectures the stage `datapath` maps and times for one adder (the
        /// Pareto set of the catalogue by the four costs of its prefix graph, thinned evenly
        /// above this count; Brent-Kung is always in). With `datapath.corners` the Sklansky and
        /// the Kogge-Stone graph are ranked besides them.
        max_candidates: i64 = 8, range(1, 64), proposed, experimental, semantic;
        /// Whether the Sklansky and the Kogge-Stone graph are candidates of every adder region,
        /// besides the thinned Pareto set. Off: only the thinned set is ranked.
        corners: bool = false, any, proposed, experimental, semantic;
        /// Whether an adder region that misses a required time with every candidate of the
        /// catalogue also gets prefix graphs built for the arrival times of its operand bits,
        /// the best of which joins its candidates as `profile`. Off: only the catalogue is
        /// ranked.
        profile: bool = false, any, proposed, experimental, semantic;
        /// The most live positions of an adder region that gets graphs for its arrival profile
        /// (`datapath.profile`). The search for them grows faster than the width, so a wider
        /// region keeps the candidates of the catalogue and is counted in the note `OPT0155`.
        profile_max_width: i64 = 64, range(4, 1024), measured("ibex.minimal, ASAP7, one enumeration and its ranks: about 5 CPU seconds at 34 positions and 45 at 64, docs/design/frontend-and-synthesis/timing-driven/logic-and-datapath"), experimental, semantic;
        /// Whether the serial adder (the ripple adder: a carry chain, one full adder a bit) is
        /// a candidate of every adder region. A region takes it only when it is the choice of
        /// the rule (the least area among the candidates that meet), saves `serial_min_gain`
        /// of the area and its results keep at least `serial_margin` of the longest clock
        /// period as slack with it. Off: only prefix adders are ranked.
        serial: bool = true, any, measured("cv32e40p.default on ASAP7 at 3000 ps and ibex.minimal on ASAP7 at 2000 ps and on sky130 at 20000 ps, five perturbed periods each, on against off through placement and legalisation, docs/design/frontend-and-synthesis/timing-driven/logic-and-datapath, section Serial adder under slack"), experimental, semantic;
        /// The share of the longest clock period that the results of an adder region must keep
        /// as slack with the serial adder for the region to take it (0.20 is 20 % of the
        /// period): in the ranking, by its slack in the trial map less the cost of the move,
        /// and after the cost of the regions that move in front of its operands. 0 takes it at
        /// any slack that is not negative.
        serial_margin: f64 = 0.20, range(0.0, 10.0), measured("ibex.minimal on sky130 at 20000 ps, the slack of a serial adder in the rank against the worst slack after placement at five perturbed periods, and the margins 0 to 0.20 on three points, docs/design/frontend-and-synthesis/timing-driven/logic-and-datapath, section Serial adder under slack"), experimental, semantic;
        /// The share of the area of its choice among the other candidates that the serial adder
        /// of a region must save for the region to take it (0.10 is 10 %). 0 takes it whenever
        /// it is not larger.
        serial_min_gain: f64 = 0.10, range(0.0, 1.0), measured("ibex.minimal on ASAP7 at 2000 ps and on sky130 at 20000 ps, five perturbed periods each, the end area with a serial incrementer that saves 2 to 6 % in the rank, docs/design/frontend-and-synthesis/timing-driven/logic-and-datapath, section Serial adder under slack"), experimental, semantic;
        /// Whether an adder region that lost operand roles is still read as an adder: an operand
        /// bit whose signal nothing reads any more (the low bits of an address that are never
        /// used) has no role, and the region is read with a constant 0 there. Off: such a
        /// region is left as lowered (`operands` in `SYN1402`).
        pruned_operands: bool = false, any, measured("ibex.minimal on ASAP7 at 2000 ps and on sky130 at 20000 ps and cv32e40p.default on ASAP7 at 3000 ps, five perturbed periods each, on against off through placement and legalisation, docs/design/frontend-and-synthesis/timing-driven/logic-and-datapath, section Regions that lost operand bits or share gates"), experimental, semantic;
        /// Whether an adder region that shares gates with another adder region is still read as
        /// an adder. Two adders with equal operand bits share the gates of those bits, and the
        /// first one keeps them: its inner gates are read from outside, and the gates of the
        /// second read outside. On, both are regions the step chooses for: a rebuilt region
        /// leaves the gates of the other, and keeps its own gates that the other still reads.
        /// Off: such regions are left as lowered (`read_from_outside` and `reads_outside` in
        /// `SYN1402`).
        shared_gates: bool = true, any, measured("cv32e40p.default on ASAP7 at 3000 ps, five perturbed periods, on against off through placement and legalisation, docs/design/frontend-and-synthesis/timing-driven/logic-and-datapath, section Regions that lost operand bits or share gates"), experimental, semantic;
        /// The error of the first timer at the role nets of the arithmetic regions, in ps: how far
        /// the slack that the step model of the flow gives at an operand or result net can be from
        /// the slack of the placed timer. The first choice of the adder architecture treats a
        /// region whose estimated slack is below minus this value as failing for sure. The value is
        /// the one of sky130 hd (the measurement is on the design page).
        timer_error: f64 = 0.0, range(0.0, 1.0e6), measured("cv32e40p.default and spi_host.default, sky130 placed front-at, the greatest pessimism, 0 as the first timer is never too slow, of the first timer at arithmetic role nets against the placed timer on the same last netlist of the run, docs/design/frontend-and-synthesis/timer-error"), experimental, semantic;
        /// Forces the architecture of adder regions, a diagnostic: each entry is
        /// `<region>=<architecture>`, the region by the name of its datapath region record
        /// (as the `region` field of the stage `datapath` report gives it) and the
        /// architecture by its name (`brent_kung`, `sklansky`, `kogge_stone`, `ripple`,
        /// `tax_l<l>_f<f>`, `sparse<n>`, `min_size_f<n>`, `min_size_bw_f<n>`). A forced region takes that architecture whatever
        /// the ranking says. Empty: none is forced.
        force: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// Leaves adder regions as they are, a diagnostic: each entry is the name of a
        /// datapath region record. An excluded region is neither ranked nor rebuilt; its
        /// times are still reported. Empty: none is excluded.
        exclude: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the trial placement behind the wire model `trial` and the command
    /// `place.trial`. Registered by the first command that reads them. The other knobs of the
    /// placement are those of `place.global` and `place.mlg`.
    pub struct WireTrialKnobs in "synth.wire" {
        /// Sum of the cell areas over the core area of the trial floorplan. Proposed: the
        /// utilisation of the reference flow of the correlation experiment X-TRIAL.
        utilisation: f64 = 0.5, range(0.01, 1.0), proposed, experimental, semantic;
        /// Core height over core width of the trial floorplan. Proposed.
        aspect_ratio: f64 = 1.0, range(0.1, 10.0), proposed, experimental, semantic;
        /// Space between core and die edge in microns. Proposed.
        margin_um: f64 = 5.0, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The row site, none or one name (a list, because a knob cannot hold free text). None
        /// takes the only CORE site of the library set; with several the trial stops with
        /// `FLP0002` and names them.
        site: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The routing layers of the trial I/O pins on the left and right edges, each with a
        /// horizontal preferred direction. There is no default that suits every technology:
        /// none stops the trial with `PIN0005`.
        io_layers_horizontal: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The routing layers of the trial I/O pins on the bottom and top edges, each with a
        /// vertical preferred direction. None stops the trial with `PIN0005`.
        io_layers_vertical: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The well tap cell of the trial floorplan, none or one name. None places no tap
        /// cells. One places them on the trial rows where `floorplan.tapcells` would, with
        /// `tap_distance_um` and `tap_endcap_master`, and keeps their area free in the trial
        /// (hard placement blockages of the overlay). No default: a kit names its own.
        tap_master: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The tap distance of the trial in microns (`distance_um` of `floorplan.tapcells`),
        /// read only with `tap_master`; 0 with a tap master is `FLP0032`.
        tap_distance_um: f64 = 0.0, range(0.0, 1.0e6), proposed, experimental, semantic;
        /// The end cap cell of the trial rows, none or one name, read only with `tap_master`.
        /// None places no end caps.
        tap_endcap_master: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The density overflow at which the trial stops (`place.global.overflow_stop` of the
        /// trial). Proposed: coarse, set by the time and correlation of X-TRIAL.
        overflow_stop: f64 = 0.3, range(0.0, 1.0), proposed, experimental, semantic;
        /// The work budget of the trial per cell, in solver work units (per iteration of the
        /// solver: the nets, the objects and fillers, and the squared bin count). The budget is
        /// this number times the cells the trial places, so a large design is not stopped early.
        /// The trial stops at the last whole iteration that fits; reaching it above
        /// `overflow_stop` is the note `PLC0408`. Set from the work units per cell that the
        /// trial needs to reach `overflow_stop` on the corpus designs (design page "Slack and
        /// wire models"). A design with movable macros also runs the filler phase and macro
        /// legalisation in full, outside the budget.
        work_per_cell: i64 = 6_000, range(1, 1_000_000_000), measured("X-TRIAL, sky130 and ASAP7 PULP corpus designs, trial placement design page"), experimental, semantic;
    }
}

/// The registered value of `map.critical_range`.
pub const CRITICAL_RANGE_DEFAULT: f64 = 0.03;

craft_api::knobs! {
    /// Knobs of the technology mapper.
    pub struct MapKnobs in "map" {
        /// The most inputs of a cut.
        cut_size: i64 = 6, range(2, 6), proposed, experimental, semantic;
        /// The most cuts kept per node.
        priority_cuts: i64 = 8, range(1, 64), proposed, experimental, semantic;
        /// The most exact local area passes of the area cover of the stage `map` after its
        /// area-flow pass. The passes of a module end at the first one that does not lower the
        /// area of its cover; when this bound ends them while they still gain, the stage gives
        /// the note `SYN0548`. 0 runs the area-flow pass only. A scoped map and the covers of
        /// the stage `remap` run two passes, whatever this says.
        exact_passes: i64 = 8, range(0, 64), measured("ibex.minimal and cv32e40p.default on ASAP7 and on sky130 at met periods, the passes until one gains nothing against two passes, docs/design/frontend-and-synthesis/technology-mapping, section Exact passes until one gains nothing"), experimental, semantic;
        /// Whether the map keeps the small cuts that the ranking drops and finds the
        /// nodes that a cell with several outputs (a full or half adder) computes together:
        /// `on` or `off`. The area cover takes the groups when they save area; the delay cover when
        /// they arrive no later (pass D) or meet the required times (area recovery). A scoped map
        /// takes none, whatever this says.
        multi_output: String = "on", one_of("off", "on"), proposed, experimental, semantic;
        /// Whether a round of the stage `remap`, of a scoped map and of the placed
        /// restructuring leaves no cell with several outputs and one drive inside its critical
        /// range: the band of `map.critical_range` times the delay of the worst path (narrowed
        /// near the target, `map.critical_narrow`) above the worst slack. One drive means that
        /// no other usable cell with several outputs can stand for the cell (the rule of the
        /// sizing families), so no later step can put another cell in its place; a cell whose family has another
        /// drive is not touched by the rule. A cell of the rule whose slack is below zero and
        /// within that range is covered again; the delay pass of a cover then takes no such
        /// cell, and the passes under required times take one only at a root that keeps the
        /// width of the range as slack. A root that no other cell implements takes the cell
        /// in any case. Read only with `map.multi_output` on. On by default: the achieved period
        /// is shorter in the median of five perturbed periods at the missed points of the
        /// corpus, and no met point is lost (design page).
        multi_output_critical: bool = true, any, measured("ibex.minimal and cv32e40p.default on ASAP7 and ibex.minimal on sky130, five perturbed periods each, on against off through placement and legalisation, docs/design/frontend-and-synthesis/timing-driven/mapping-with-timing, section Cells with two outputs inside the critical range"), experimental, semantic;
        /// Whether the area cover of the stage `map` may put one signal on two inputs of a cell,
        /// one of them negated: a cell of `k + 1` inputs then covers a function of `k` signals
        /// when it is smaller than every cell of that function (an AND-OR-invert of two pairs
        /// as a two-way multiplexer with the select and its complement). The complement is one
        /// inverter for all the cells that read it. `off`: never. `relaxed`: only in a design
        /// that the pass `relax_area` of the stage `logic_opt` found relaxed (the worst slack
        /// of its trial map is at least `logic_opt.relax_area_margin` of the longest clock
        /// period). `room`: also when that slack is at least
        /// `logic_opt.relax_area_regions_margin` of the period. `on`: always. A design for
        /// which `relax_area` made no trial map takes the forms only with `on`. The trial maps
        /// and the covers under arrival and required times never take them.
        tied_pins: String = "room", one_of("off", "relaxed", "room", "on"), literature("Benini and De Micheli, A survey of Boolean matching techniques for library binding, 1997, cell inputs bridged together"), experimental, semantic;
        /// The target stage gain `h_t` of the delay of a match, `p + g*h_t` (fanout of 4). A scoped
        /// map covers at `timing.gain_target` instead (the model of the step, `APP1439` for a
        /// value given).
        gain: f64 = 4.0, range(1.5, 16.0), literature("Sutherland, Sproull and Harris, Logical Effort, 1999, the fanout-of-4 point"), experimental, semantic;
        /// Whether a node whose load exceeds `map.gain` times the input capacitance of its cell
        /// pays for the ideal buffer tree that buffering builds. A scoped map takes it on,
        /// whatever this says (`APP1439` for a value given).
        fanout_term: bool = true, any, literature("Sutherland, Sproull and Harris, Logical Effort, 1999; Rezvani and Pedram, 2003"), experimental, semantic;
        /// The gain a cover prices a cell at. `target`: every cell at the target gain, whatever
        /// its load. `load`: the gain the load of its node gives, held between 1 and the target
        /// gain while the largest cell of the sizing family of the cell reaches the target at
        /// that load; above it that largest cell drives the load itself, or, with the fanout
        /// term, it is the root of the ideal buffer tree, as the timer's gain mode has it.
        /// Read by the scoped map, the remap of synthesis and the placed restructuring.
        cell_gain: String = "target", one_of("target", "load"), literature("Sutherland, Sproull and Harris, Logical Effort, 1999: the delay of a stage is p + g h at the gain h its load gives, and sizing brings a stage to the target gain only within the sizes its family has"), experimental, semantic;
        /// How outputs that miss their required time are relaxed in a scoped map:
        /// `per_output` each to its own best arrival; `slack` every output of the module by
        /// the worst slack of the best arrivals, so no output is left with less slack than
        /// that.
        relax: String = "slack", one_of("per_output", "slack"), measured("ibex.minimal and cv32e40p.default ASAP7 and ibex.minimal sky130, placed flow at five periods a point: slack is faster at one point that misses and equal within the spread at two, for -1.4 to +2.6 % area and 9 to 18 % more CPU time there, and no larger at the points that meet, see the design page"), experimental, semantic;
        /// What the map covers: `all` the whole Bit IR, written as a new netlist; `critical`
        /// the gates of the netlist that `map.critical` picks, plus `map.scope_halo` levels
        /// of their fan-in gates; `noncritical` the other gates. A gate is a library cell named
        /// `g<k>` with a Liberty function, never a buffer or a cell of the RTL. A scoped map covers its region under the times of the timer view and splices
        /// it into the netlist.
        scope: String = "all", one_of("all", "critical", "noncritical"), proposed, experimental, semantic;
        /// The critical-set selector: `slack` takes the gates whose slack is below
        /// `map.critical_slack`; `wns_range` those whose slack is at most the worst slack plus
        /// `map.critical_range` times the delay of the worst path (narrowed near the target,
        /// `map.critical_narrow`); `percent_cells` the `map.critical_percent`
        /// percent of gates with the worst slack, ties by instance ID.
        critical: String = "wns_range", one_of("slack", "wns_range", "percent_cells"), literature("Singh, Wang, Brayton and Sangiovanni-Vincentelli, 1988, the epsilon-critical network"), experimental, semantic;
        /// The slack in ps below which `map.critical = slack` takes a gate.
        critical_slack: f64 = 0.0, any, proposed, experimental, semantic;
        /// The window of `map.critical = wns_range`, as a multiple of the delay of the worst
        /// path (its arrival at the endpoint less the arrival at its first pin): the epsilon of
        /// the selector. The delay of a path does not move with the clock period, so the window
        /// takes the same gates at every period that leaves the same paths failing by far
        /// (`map.critical_narrow` says how far). No timer error is measured, so this knob sets
        /// it. A given value is noted `SYN0461`, the registered value `SYN0465`.
        critical_range: f64 = CRITICAL_RANGE_DEFAULT, range(0.0, 100.0), measured("ASAP7 and sky130 ibex.minimal and cv32e40p.default, placed flow at five clock periods, see the design page"), experimental, semantic;
        /// The worst slack, as a multiple of the delay of the worst path, below which the window
        /// of `map.critical = wns_range` is halved, and halved again for each halving of the
        /// worst slack: near its target the remap takes fewer gates. 0 never halves.
        critical_narrow: f64 = 0.1, range(0.0, 100.0), measured("ASAP7 and sky130 ibex.minimal and cv32e40p.default, placed flow at five clock periods, see the design page"), experimental, semantic;
        /// The share in percent of the gates that `map.critical = percent_cells` takes.
        critical_percent: f64 = 10.0, range(0.0, 100.0), proposed, experimental, semantic;
        /// The levels of fan-in gates added to the critical gates of `map.scope = critical`.
        scope_halo: i64 = 1, range(0, 8), literature("Singh, Wang, Brayton and Sangiovanni-Vincentelli, 1988, the epsilon-critical network"), experimental, semantic;
        /// The most cost of one region of a scoped map: a connected region above it is cut into
        /// parts of about this cost along nets that become leaves and outputs. The cost of a
        /// gate is one plus its pins. Small parts balance the threads; large parts raise the peak memory. The default is not measured.
        region_cost: i64 = 20000, range(1, 100_000_000), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the technology-independent optimisation. The passes of the stage `logic_opt` are
    /// the entries of its pipeline (`expand_xor`, `balance`, `rewrite`, ...); the options `zeros`,
    /// `k`, `n` and `conflicts` of those entries set the knobs below for that entry.
    pub struct LogicOptKnobs in "logic_opt" {
        /// Accept the replacements that keep the size (`rewrite -z`, `refactor -z`): the option
        /// `zeros` of the passes `rewrite` and `refactor`. The default pipeline sets it on the
        /// entries that ABC's script runs with `-z`.
        zeros: bool = false, any, literature("Mishchenko, Chatterjee and Brayton, 2006, DAG-Aware AIG Rewriting: A Fresh Look at Combinational Logic Synthesis (zero-gain replacements)"), experimental, semantic;
        /// The most leaves of the cut of `resub` (`-K`): the option `k` of the pass `resub`. The
        /// value here is the default of the ABC command; the default pipeline gives the entry 6.
        resub_cut: i64 = 8, range(4, 16), literature("ABC, src/base/abci/abc.c, Abc_CommandResubstitute (nCutsMax = 8), berkeley-abc/abc as read at commit 6c5104934c90eb3cdef9ea063318f7588908a185 of YosysHQ/abc"), experimental, semantic;
        /// The most nodes that `resub` adds for a replacement (`-N`): the option `n` of the pass
        /// `resub`. The value here is the default of the ABC command; the default pipeline gives the
        /// entry 2.
        resub_steps: i64 = 1, range(0, 3), literature("ABC, src/base/abci/abc.c, Abc_CommandResubstitute (nNodesMax = 1), berkeley-abc/abc as read at commit 6c5104934c90eb3cdef9ea063318f7588908a185 of YosysHQ/abc"), experimental, semantic;
        /// The conflicts at one node of the sweeping command `fraig` (`&fraig -C`). A budget in
        /// conflicts, never in time.
        conflicts: i64 = 3000, range(1, 1_000_000_000), measured("cv32e40p.default, per module and flat, and cvfpu.full as one job (the sweep: -C 100 to 3000 give the same AND counts within 0.04 %), docs/design/frontend-and-synthesis/logic-optimisation"), experimental, semantic;
        /// The most rounds of the pass `fx` on a unit (cover, extraction, `dc2`): the
        /// option `rounds` of the pass. A round that does not lower the AND count ends the unit.
        fx_rounds: i64 = 3, range(1, 100), measured("ibex and cv32e40p on ASAP7 and sky130 (three rounds; ten give 0.3 to 0.5 % more AND gates removed for three times the time), docs/design/frontend-and-synthesis/logic-optimisation"), experimental, semantic;
        /// Run the resubstitution with don't cares on the nodes of the cover in each round of the
        /// pass `fx`, before the extraction: the option `dc` of the pass.
        fx_dc: bool = false, any, measured("ibex and cv32e40p on ASAP7 and sky130, the placed flow at nine points (with it the area falls by 0.4 to 2.7 % at the four points that meet the period, and the achieved period on cv32e40p on ASAP7 at 1000 ps is 1.2 to 3.6 % longer in each of five period runs), docs/design/frontend-and-synthesis/logic-optimisation"), experimental, semantic;
        /// The conflicts of one proof of the resubstitution with don't cares of the pass `fx`:
        /// the option `dc_conflicts` of the pass. A budget in conflicts, never in time; a proof
        /// that it leaves open drops the candidate.
        fx_dc_conflicts: i64 = 1000, range(0, 1_000_000_000), measured("ibex and cv32e40p on ASAP7 (no proof left open at 1000 conflicts in 49,541 and 33,858 calls), docs/design/frontend-and-synthesis/logic-optimisation"), experimental, semantic;
        /// Leave the four-way multiplexers that the library has a cell for out of the optimisation,
        /// so that the mapper still finds their shape.
        keep_mux: bool = false, any, proposed, experimental, semantic;
        /// Run the pass `late_cofactor` of the stage `logic_opt`: the late roots of the Bit IR (by
        /// the slack of a trial map) are cofactored on their late signal before the map.
        late_cofactor: bool = true, any, measured("ibex.minimal and cv32e40p.default on ASAP7 and ibex.minimal on sky130, five perturbed periods at each of seven points, the pass on against the pass off, docs/design/frontend-and-synthesis/timing-driven/late-cofactoring"), experimental, semantic;
        /// The most levels between a root and its late signal, for `late_cofactor`.
        late_cofactor_depth: i64 = 24, range(1, 1000), proposed, experimental, semantic;
        /// The most gates between a late signal and its root, for `late_cofactor`; the cone of a
        /// root is at most eight times as many gates.
        late_cofactor_window: i64 = 512, range(1, 1_000_000), proposed, experimental, semantic;
        /// The most late signals tried for one root, for `late_cofactor`.
        late_cofactor_candidates: i64 = 64, range(1, 10_000), proposed, experimental, semantic;
        /// The gates `late_cofactor` may make in a module, in percent of the AND gates of the
        /// module.
        late_cofactor_budget_pct: f64 = 20.0, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The least gain of a root that `late_cofactor` replaces, in gate units (levels).
        late_cofactor_min_gain: i64 = 2, range(1, 1000), proposed, experimental, semantic;
        /// The most rounds of `late_cofactor`.
        late_cofactor_rounds: i64 = 2, range(1, 100), proposed, experimental, semantic;
        /// Read the arrivals of `late_cofactor` as unit levels of the Bit IR (every cut point at
        /// 0) and not from the trial map; the roots are still those with a negative slack.
        late_cofactor_unit_levels: bool = true, any, proposed, experimental, semantic;
        /// The least miss of a root of `late_cofactor`, in gate units: a node whose negative
        /// slack in the trial map is smaller than this many gate units is no root, so a design
        /// within reach of its period is left as it is.
        late_cofactor_min_miss: i64 = 2, range(0, 1000), proposed, experimental, semantic;
        /// The share of the longest clock period that the worst slack of the trial map must
        /// miss by for `late_cofactor` to act (0.10 is 10 % of the period); with a smaller miss
        /// the pass changes nothing and gives the note `SYN0945`. 0 lets it act on any miss.
        late_cofactor_margin: f64 = 0.10, range(0.0, 10.0), measured("ibex.minimal and cv32e40p.default on ASAP7 and ibex.minimal on sky130, five perturbed periods at each of seven points, the trial miss of each against the pass on and off, docs/design/frontend-and-synthesis/timing-driven/late-cofactoring, section Evidence, The margin gate"), experimental, semantic;
        /// After the default pipeline of the stage `logic_opt`, apply the area forms where a trial
        /// map shows slack: when the worst slack of the trial is at least
        /// `relax_area_margin` of the longest clock period, the adders and carry chains with an
        /// operand that is all constant end as regions and the script runs once more with the
        /// don't-care step of `fx` on (the pass `relax_area`). Otherwise the pass changes nothing.
        relax_area: bool = true, any, measured("ibex.minimal and cv32e40p.default on ASAP7 and on sky130, five perturbed periods at each of eight points, the pass on against the pass off, docs/design/frontend-and-synthesis/logic-optimisation, section Area forms under slack"), experimental, semantic;
        /// The share of the longest clock period that the worst slack of the trial map of
        /// `relax_area` must reach for the area forms to apply (0.10 is 10 % of the period).
        relax_area_margin: f64 = 0.10, range(0.0, 10.0), measured("ibex.minimal on ASAP7 and on sky130, margins 0 to 0.25 at five perturbed periods of each point, the gate against the trial slack, docs/design/frontend-and-synthesis/logic-optimisation, section Area forms under slack"), experimental, semantic;
        /// Whether `relax_area`, when the worst slack of its trial map is below
        /// `relax_area_margin` and at least `relax_area_regions_margin` of the period, still ends
        /// the adders and carry chains with a constant operand that have `relax_area_margin` at
        /// their own results, and runs the script once more for them (the don't-care step of
        /// `fx` stays as it was). Off: a design below the margin is left as the script made it.
        relax_area_regions: bool = true, any, measured("ibex.minimal on ASAP7 at 2000 and 1600 ps, five perturbed periods each, the rule on against off through placement and legalisation, docs/design/frontend-and-synthesis/logic-optimisation, section Area forms under slack"), experimental, semantic;
        /// The share of the longest clock period that the worst slack of the trial map of
        /// `relax_area` must reach for the adder regions to be read for slack of their own
        /// (`relax_area_regions`). Negative lets a design that misses by less than that share
        /// in.
        relax_area_regions_margin: f64 = 0.02, range(-10.0, 10.0), measured("ibex.minimal on ASAP7, the trial slack of five perturbed periods at 1600 ps and at 2000 ps and the rule at any slack against off at 700, 1000 and 1600 ps and on cv32e40p.default at 1000 ps, docs/design/frontend-and-synthesis/logic-optimisation, section Area forms under slack"), experimental, semantic;
    }
}

craft_api::knobs! {
    /// The switches of the Word IR passes of `elaborate`.
    pub struct WordPassKnobs in "synth.word" {
        /// Run the pass `gvn`: equal values of a module become one value. Off, the
        /// pass is not in the default pipeline, and a pipeline that names it is `APP0120`.
        gvn: bool = true, any, proposed, experimental, semantic;
        /// Run the pass `canonicalize`: constant folding, identities, bit moves, selects and
        /// canonical compares of the Word IR. Off, the pass is not in the default pipeline,
        /// and a pipeline that names it is `APP0120`.
        canonicalize: bool = true, any, proposed, experimental, semantic;
        /// The rule `undef_arm` of `canonicalize`: a free value that only one select reads takes
        /// the value of the other arm. Off, the free value stays, as the padding of an expansion
        /// must until the check has read its record. (The name is not `canonicalize.undef`:
        /// the knob `synth.word.canonicalize` is a leaf, and a leaf cannot be a prefix.)
        canonicalize_undef: bool = true, any, proposed, experimental, semantic;
        /// Specialise the arms of a select under its condition where the clone joins a compare
        /// that the module has (rule 6 of `canonicalize`).
        arm_specialise: bool = true, any, proposed, experimental, semantic;
        /// The compare rules of `canonicalize`: decoders (`extract(shl(1, x), i, 1)` is
        /// `eq(x, i)`) and shifts by a constant as bit moves, one order of minimum and maximum, a
        /// compare and a subtract of one pair as one subtract, `eq` of a sum without a carry chain
        /// and `ult` of a sum as a borrow (rules 10 to 12).
        compare_rules: bool = true, any, proposed, experimental, semantic;
        /// Rule 12b also for a sum that other ops read: the sum stays for them and the compare
        /// no longer waits for the carry (a timing rule). Off: measured on the design page
        /// "Word IR optimisation": it gains slack at some points that miss their period and
        /// costs area where the period is met.
        add_eq_shared: bool = false, any, proposed, experimental, semantic;
        /// Narrow ops by known bits, value ranges and demanded bits (the pass `width_reduce`). Off,
        /// the pass narrows only the dividends of guarded divisions. The pass is in the
        /// default pipeline either way.
        width_reduce: bool = true, any, proposed, experimental, semantic;
        /// Run the pass `retype_array_reg`: a flat register that is read and written by whole
        /// elements of one grid becomes a register of array type before `sroa`, so its rows
        /// split and each row gets its own write enable. Off, the pass is not in the default
        /// pipeline, and a pipeline that names it is `APP0120`.
        retype_array_reg: bool = true, any, proposed, experimental, semantic;
        /// Run the pass `resource_share`: operators that are never observed together become
        /// one operator on selected operands, where the estimated area falls. Off, the pass is
        /// not in the default pipeline, and a pipeline that names it is `APP0120`.
        resource_share: bool = false, any, proposed, experimental, semantic;
        /// Count the (G, P) chains (priority encoders, leading-one detectors, arbiters) and the
        /// prefix-AND/OR patterns (negation, increment, decrement, conditional negate, lowest-set-bit
        /// formulas) of the Word IR in the stage `lower` and report them. Read-only: nothing is
        /// changed. Off by default: a normal run pays nothing; the benchmark turns it on.
        count_scans: bool = false, any, proposed, experimental, semantic;
        /// With `synth.word.count_scans`, also map the logic that those structures cover, alone,
        /// and report its area. Off by default (it maps scratch circuits).
        scan_area: bool = false, any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the pass `expand_array_get`.
    pub struct ExpandArrayGetKnobs in "synth.word.expand_array_get" {
        /// The decoded form of an array read where it has fewer AND nodes than the tree of
        /// selects (the rule of `sc_word::select_form`). Off, every read is the tree.
        decoded: bool = true, any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the pass `expand_shiftx`.
    pub struct ExpandShiftxKnobs in "synth.word.expand_shiftx" {
        /// The tree of selects over the bits below an affine start where it has fewer selects
        /// than the shift (the rule of `sc_word::select_form`). Off, every extract is the shift.
        tree: bool = true, any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the pass `csa_merge`.
    pub struct CsaMergeKnobs in "synth.word.csa_merge" {
        /// The pattern set `trees`: every sum of three terms or more, or with a
        /// product, becomes one `macc`. Off, the pass changes nothing and the lowering
        /// keeps the fixed expansion of each `add` and `mul`.
        trees: bool = true, any, proposed, experimental, semantic;
        /// The pattern set `exact_extensions`: the zero or sign extension of a narrower sum or
        /// product joins the outer `macc` when the integer value of the narrower value provably
        /// fits its width, so the truncation at that width does nothing. Off, such a value stays
        /// one operand.
        exact_extensions: bool = true, any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the pass `legalize_booth`.
    pub struct LegalizeBoothKnobs in "synth.word.legalize_booth" {
        /// Write a product of two factors that are no constants as the rows of its radix-4
        /// Booth digits (MacSorley 1961), plain terms of a `macc`, where `mode` takes it. Off,
        /// the pass changes nothing and the lowering keeps the AND rows of each product.
        rows: bool = false, any, proposed, experimental, semantic;
        /// Which products become Booth rows: `auto` compares the delay of the sum with the AND
        /// rows, `d(and2) + stages(h_and) * d_fa`, and with the Booth rows, `d(xor2) +
        /// d(select) + stages(h_booth) * d_fa` (the stages of a Dadda tree, Dadda 1965; the
        /// cells of the library: the full adder from its slowest input to the sum, the smallest
        /// AND, XOR and AND-OR cells); `always` takes every product; `never` none, and the pass
        /// changes nothing.
        mode: String = "auto", one_of("auto", "always", "never"), proposed, experimental, semantic;
        /// The share of the estimate with the AND rows, in percent, that the estimate with the
        /// Booth rows must win by under `mode = auto`. 0 takes a product whose estimates are
        /// equal.
        margin_pct: f64 = 0.0, range(0.0, 100.0), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the clock gate insertion.
    pub struct ClockGateKnobs in "synth.clock_gating" {
        /// Insert clock gates in front of registers that share a clock and an enable. On, the
        /// lowering keeps every register enable on the flop (the clock gate counts as a carrier
        /// of the enable), so the enable reaches the pass as a literal; a register that no
        /// gate takes keeps its enable and is built as any enable register. An enable that no
        /// library flop carries is then built as logic after the logic optimisation, which did
        /// not see it (`SYN0130`). Off, the lowering and the netlist are as without the pass.
        enable: bool = true, any, measured("ibex.minimal on sky130, replay power after CTS, widths 1 to 4, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// The fewest register bits of a group that get a gate of their own. The published
        /// reference points are 0 (every group) and 10 registers, in the published sources of two
        /// clock gating tools (see the design page).
        min_width: i64 = 4, range(1, 1_000_000), measured("ibex.minimal on sky130, replay power after CTS, widths 1 to 4, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// Share gates by implication: a group below `min_width` whose enable implies the enable
        /// of a gated group of the same clock joins that gate and keeps its own enable. Each
        /// implication is proved by SAT. Groups whose enables are equal functions share one gate
        /// whatever this value is.
        implication: bool = false, any, measured("ibex.minimal and snitch_cluster.minimal on sky130, gated bits and step CPU with the knob on and off, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// The SAT conflicts the pass spends on one equality or implication between two enables.
        /// A relation that is not decided is not applied (`SYN1205`, `SYN1206`).
        implication_conflicts: i64 = 1000, range(1, 1_000_000_000), proposed, experimental, semantic;
        /// The most gated groups of one clock that a small group asks about.
        max_candidates: i64 = 8, range(1, 1_000), proposed, experimental, semantic;
        /// Take the holds that stay in the data of a flop, with or without an enable (a slice of
        /// a register that holds while another slice loads, a table written by entry and field, a
        /// flush to a constant), into the enable of the flop, in the pass `legalize_dff`, for
        /// groups of at least `min_width` flops that get one new enable, so each such group can
        /// get its own clock gate.
        data_holds: bool = true, any, measured("cva6.narrow, ibex.minimal and cv32e40p.default on sky130, docs/design/frontend-and-synthesis/bit-lowering"), experimental, semantic;
        /// Search for an enable of a flop that has none, from the condition under which the flop
        /// keeps its value (the method of the clock gating of ABC, `cgt`). Found enables join
        /// the keys of the groups, so the width, the sharing and the classes count them. Off, the
        /// pass does not search.
        hold: bool = true, any, measured("corpus synthesis at sky130, 21 designs, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// The most logic levels from the inputs of a node of the data cone of a flop that the
        /// search takes as a candidate hold condition (`nLevelMax` of `cgt`).
        hold_levels: i64 = 25, range(1, 1_000_000), literature("ABC, src/opt/cgt/cgtCore.c, Cgt_SetDefaultParams (nLevelMax = 25), berkeley-abc/abc as read at commit 6c5104934c90eb3cdef9ea063318f7588908a185 of YosysHQ/abc"), experimental, semantic;
        /// The most candidate nodes the search tries for one flop bit; a bit over it is skipped
        /// and counted (`nCandMax` of `cgt`, which does not enforce it).
        hold_candidates: i64 = 1000, range(1, 1_000_000), literature("ABC, src/opt/cgt/cgtCore.c, Cgt_SetDefaultParams (nCandMax = 1000), berkeley-abc/abc as read at commit 6c5104934c90eb3cdef9ea063318f7588908a185 of YosysHQ/abc"), experimental, semantic;
        /// The SAT conflicts the search spends on one candidate (`nConfMax` of `cgt`, 10 there). A
        /// candidate that is not decided is dropped and counted.
        hold_conflicts: i64 = 100, range(1, 1_000_000_000), measured("ibex.minimal, cva6.default and opentitan.earlgrey synthesis at sky130, one-knob sweep against the cgt value 10 (nConfMax, ABC src/opt/cgt/cgtCore.c), docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// The variables a solver of the hold search holds before it is dropped for a new one at
        /// the next flop (`nVarsMin` of `cgt`). A query propagates through every clause that
        /// reads its literals, so a solver that keeps the cones of a whole task costs more for
        /// each query.
        hold_vars: i64 = 1000, range(1, 1_000_000_000), literature("ABC, src/opt/cgt/cgtCore.c, Cgt_SetDefaultParams (nVarsMin = 1000), berkeley-abc/abc as read at commit 6c5104934c90eb3cdef9ea063318f7588908a185 of YosysHQ/abc"), experimental, semantic;
        /// The flops a solver of the hold search serves before it can be dropped (`nFlopsMin` of
        /// `cgt`).
        hold_flops: i64 = 10, range(1, 1_000_000_000), literature("ABC, src/opt/cgt/cgtCore.c, Cgt_SetDefaultParams (nFlopsMin = 10), berkeley-abc/abc as read at commit 6c5104934c90eb3cdef9ea063318f7588908a185 of YosysHQ/abc"), experimental, semantic;
        /// Search a hold condition over a cut of the data cone (an OR of cubes of at most
        /// `hold_cover_vars` nodes) for the bits the hold search left without an enable, as a
        /// function of several nodes (the cover search of the design page "Clock gating"). Found
        /// enables join the keys as those of the hold search do. Off, the pass does not search.
        hold_cover: bool = true, any, measured("synthesis of cva6.default at sky130, search off against on, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// The most variables of the cut of one bit, with the flop and its synchronous control.
        /// The truth tables of the search have `2^vars` bits; the bound of the ISOP is 16.
        hold_cover_vars: i64 = 16, range(2, 16), measured("ibex.minimal, cva6.default and opentitan.earlgrey synthesis at sky130, one-knob sweep, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// The probability constraints `i / alphas`, `i = 1..alphas`, of the prime selection (the
        /// `alpha_i` of Benini and De Micheli, TCAD 1996, p. 639, a fixed schedule).
        hold_cover_alphas: i64 = 4, range(1, 64), measured("ibex.minimal and cva6.default synthesis at sky130, one-knob sweep, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// The recursion steps of the branch and bound of one bit and one constraint; at the cap
        /// the best selection so far stands (`SYN1230`).
        hold_cover_steps: i64 = 4096, range(1, 1_000_000_000), measured("ibex.minimal and cva6.default synthesis at sky130, one-knob sweep, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
        /// End the clock trace at the clock sources of the constraints (the objects of
        /// `create_clock`, the targets of `create_generated_clock`) as well as at module inputs,
        /// so flops clocked from a pad pin, a black-box pin or a generated clock count as traced.
        /// Off, only module inputs end it. On by default: on `opentitan.earlgrey` it lowers the
        /// area, the run time and the peak memory of the whole synthesis run.
        constraint_roots: bool = true, any, measured("opentitan.earlgrey synthesis at sky130, area, step time and peak memory with the knob on and off, docs/design/frontend-and-synthesis/clock-gating"), experimental, semantic;
    }
}

/// The knobs of the synthesis passes with the self-checks on: what the tests of the passes run
/// with (`run.self_check` is off by default).
#[doc(hidden)]
#[must_use]
pub fn dev_knob_defs() -> Vec<craft_api::knob::KnobDef> {
    use craft_api::knob::{KnobValue, Knobs as _};
    let mut v = SynthKnobs::defs();
    v.extend(ExpandArrayGetKnobs::defs());
    v.extend(ExpandShiftxKnobs::defs());
    v.extend(CsaMergeKnobs::defs());
    v.extend(LegalizeBoothKnobs::defs());
    v.extend(RunSelfCheck::defs().into_iter().map(|mut d| {
        d.default = KnobValue::Bool(true);
        d
    }));
    v
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobClass, KnobDef, KnobType, KnobValue, Knobs, Provenance};

    use super::*;

    fn all() -> Vec<KnobDef> {
        let mut v = SynthKnobs::defs();
        v.extend(RunSelfCheck::defs());
        v.extend(DatapathKnobs::defs());
        v.extend(MapKnobs::defs());
        v.extend(LogicOptKnobs::defs());
        v.extend(ClockGateKnobs::defs());
        v.extend(WordPassKnobs::defs());
        v.extend(ExpandArrayGetKnobs::defs());
        v.extend(ExpandShiftxKnobs::defs());
        v.extend(CsaMergeKnobs::defs());
        v.extend(LegalizeBoothKnobs::defs());
        v
    }

    fn by(n: &str) -> KnobDef {
        all().into_iter().find(|d| d.name == n).unwrap()
    }

    #[test]
    fn the_critical_range_constant_is_the_registered_default() {
        assert_eq!(
            by("map.critical_range").default,
            KnobValue::Float(CRITICAL_RANGE_DEFAULT)
        );
    }

    #[test]
    fn the_bound_of_the_hold_splits_is_the_default_width_of_a_gate_group() {
        assert_eq!(
            by("synth.clock_gating.min_width").default,
            KnobValue::Int(i64::from(crate::ff_extract::HOLD_MIN_BITS))
        );
    }

    #[test]
    fn every_default_passes_its_own_check_and_has_help() {
        for d in all() {
            assert_eq!(d.check(&d.default).unwrap(), d.default, "{}", d.name);
            assert!(d.doc.len() > 20, "{} has no help text", d.name);
        }
    }

    #[test]
    fn the_clock_gate_knobs_have_measured_defaults() {
        assert_eq!(
            by("synth.clock_gating.enable").default,
            KnobValue::Bool(true)
        );
        assert_eq!(
            by("synth.clock_gating.min_width").default,
            KnobValue::Int(4)
        );
        assert_eq!(
            by("synth.clock_gating.implication").default,
            KnobValue::Bool(false)
        );
        for n in [
            "synth.clock_gating.enable",
            "synth.clock_gating.min_width",
            "synth.clock_gating.implication",
        ] {
            assert!(matches!(by(n).provenance, Provenance::Measured(_)), "{n}");
        }
        for n in [
            "synth.clock_gating.implication_conflicts",
            "synth.clock_gating.max_candidates",
        ] {
            assert!(matches!(by(n).provenance, Provenance::Proposed), "{n}");
        }
        assert!(
            by("synth.clock_gating.min_width")
                .check(&KnobValue::Int(0))
                .is_err()
        );
    }

    #[test]
    fn names_defaults_and_ranges_follow_the_plan() {
        assert_eq!(by("run.self_check").default, KnobValue::Bool(false));
        assert_eq!(by("synth.self_check_patterns").default, KnobValue::Int(64));
        assert_eq!(by("map.cut_size").default, KnobValue::Int(6));
        assert_eq!(by("map.cut_size").ty, KnobType::Int { min: 2, max: 6 });
        assert_eq!(by("map.priority_cuts").default, KnobValue::Int(8));
        assert_eq!(
            by("map.priority_cuts").ty,
            KnobType::Int { min: 1, max: 64 }
        );
        assert_eq!(by("logic_opt.conflicts").default, KnobValue::Int(3000));
        assert_eq!(by("logic_opt.keep_mux").default, KnobValue::Bool(false));
    }

    #[test]
    fn provenance_and_class() {
        assert_eq!(by("map.cut_size").provenance, Provenance::Proposed);
        for d in all() {
            assert_eq!(d.class, KnobClass::Semantic, "{}", d.name);
        }
    }

    #[test]
    fn out_of_range_values_are_refused() {
        assert!(by("map.cut_size").check(&KnobValue::Int(7)).is_err());
        assert!(by("map.cut_size").check(&KnobValue::Int(1)).is_err());
        assert!(by("logic_opt.conflicts").check(&KnobValue::Int(0)).is_err());
        assert!(by("logic_opt.resub_cut").check(&KnobValue::Int(3)).is_err());
        assert!(
            by("logic_opt.resub_steps")
                .check(&KnobValue::Int(4))
                .is_err()
        );
        assert!(
            by("synth.self_check_patterns")
                .check(&KnobValue::Int(1))
                .is_err()
        );
    }
}

craft_api::knobs! {
    /// Knobs of the design for test steps.
    pub struct DftKnobs in "dft" {
        /// Instance name patterns of flops that stay plain flops and are not mapped to scan cells. `*` stands for any run of characters and `?` for one. A pattern is matched
        /// against the instance name of the flop within its module, such as `q_reg[5]`. The
        /// mapping counts them (`SYN1301`).
        exclude: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// What a flop gets when no scan cell of the libraries has its function: `mux` puts a
        /// library 2-input multiplexer in front of its data pin at mapping time, so the area and
        /// the timing see it, and the flop keeps its place among the scan flops; `exclude` leaves it a plain flop
        /// and counts it.
        no_scan_twin: String = "mux", one_of("mux", "exclude"), proposed, experimental, semantic;
        /// The number of scan chains of each domain (a clock port and its edge) that the pass `scan` builds. With `dft.max_length` also set, the count is a lower bound and the length an upper bound.
        chains: i64 = 1, range(1, 1_000_000), proposed, experimental, semantic;
        /// The most flops in one scan chain, 0 for no limit. The chain count of a domain grows to keep the chains within it.
        max_length: i64 = 0, range(0, 1_000_000_000), proposed, experimental, semantic;
        /// How the pass `scan` forms the domains: `none` gives each clock port and edge its own chains; `edges` puts the falling-edge flops of one clock before its rising-edge flops in the same chains; `clocks` is not offered (error `DFT0030`).
        mix: String = "none", one_of("none", "edges", "clocks"), proposed, experimental, semantic;
        /// The signal that the test pin of a clock gate takes when the pass `scan` wires a tied test pin: the scan enable, or the test mode.
        gate_test_enable: String = "scan_enable", one_of("scan_enable", "test_mode"), proposed, experimental, semantic;
        /// What the pass `scan` does with an asynchronous set or reset that is driven from inside the design: `hold_inactive` puts a gate on the test mode in front of it so it is inactive in test; `off` leaves it, and the rule check then fails.
        reset_fix: String = "hold_inactive", one_of("hold_inactive", "off"), proposed, experimental, semantic;
        /// Reorder the scan chains by the placement in `dft.reorder`. Off, the step changes nothing and reports the scan wirelength of the chains as they are.
        reorder: bool = true, any, proposed, experimental, semantic;
        /// Let `dft.reorder` cut the cells of the chains of a partition into clusters by position and give each cluster to a chain, keeping the chain lengths. Off, each chain keeps its cells and only their order changes.
        reorder_rebalance: bool = true, any, proposed, experimental, semantic;
        /// The period of a test vector in the STIL protocol of `io.write_stil`, in nanoseconds: the period of the test clock of the tester. A vector applies the inputs at time 0, compares the outputs at a quarter of the period and pulses a clock from a half to three quarters of the period. Not giving the knob is the note `DFT0049`.
        test_period_ns: f64 = 100.0, range(0.004, 1_000_000.0), proposed, experimental, semantic;
    }
}
