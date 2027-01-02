//! The knobs of the timer.

craft_api::knobs! {
    /// Knobs of the timer.
    pub struct TimingKnobs in "timing" {
        /// The number of items one parallel chunk covers. The cut depends on this value and
        /// never on the thread count. Measured on `ibex-small`, dev build, on the timing
        /// updates of timing-driven placement net weights, see the design page.
        grain: i64 = 4, range(1, i64::MAX), measured("ibex-small, dev build, placement weight updates, commit 07f1840d27, docs/design/placement/timing-driven-placement"), experimental, non_semantic;
        /// How cell delays are computed: `correlate` reads the NLDM tables, with linear
        /// extrapolation outside them; `gain` uses the fitted plane at the actual gain without a
        /// clamp, and an ideal tree of the smallest buffer on each net that sizing cannot bring to
        /// `timing.gain_target`, for timing a netlist before buffering. Proposed; the design
        /// page reports the error of both against the reference timer on the pinned designs.
        delay_calc: String = "correlate", one_of("correlate", "gain"), proposed, experimental, semantic;
        /// The target stage gain of `timing.delay_calc = gain`: a net whose load exceeds this
        /// many times the input capacitance of the largest cell of its driver's sizing family
        /// (the driver's own without a family) gets an ideal buffer tree; below that the net is
        /// timed unbuffered at its real gain. The fanout-of-4 point of logical effort.
        gain_target: f64 = 4.0, range(1.000_001, 1000.0), literature("Sutherland, Sproull, Harris, Logical Effort, Morgan Kaufmann, 1999 (fanout-of-4)"), experimental, semantic;
        /// The tree of a net in the wire estimate before routing (the Steiner wire model of the
        /// timer, the trees of the stage `buffer` and of the rebuffering): `min_length` a FLUTE tree at every degree, the shortest tree the
        /// builder finds; `shallow` a FLUTE tree up to `timing.pd_degree` pins and a
        /// Prim-Dijkstra tree with `timing.pd_alpha` above, which shortens the paths to far
        /// sinks and costs length. Under `min_length` the estimate reads neither of the two
        /// knobs (`TIM0448` when one is set). The topology of the global router and the clock tree
        /// builders do not read this knob. Measured against a routed open design, see the design page.
        estimate_tree: String = "min_length", one_of("min_length", "shallow"), measured("sky130 ibex.minimal routed and extracted (bench/reference/ibex-routed), nets of 11 to 50 loads: wire delay, sink slew and mean endpoint slack error closer than `shallow`, docs/design/timing/steiner-trees"), experimental, semantic;
        /// Nets with more pins than this get a Prim-Dijkstra tree; smaller nets get a FLUTE tree.
        /// Read by the topology of the global router and its estimate and by the clock tree
        /// builders, and by the wire estimate of the timer only under `timing.estimate_tree = shallow`.
        /// Proposed: placed Ibex and a stand-in placement do not separate 11 from nearby values, see the design page.
        pd_degree: i64 = 11, range(2, i64::MAX), proposed, experimental, semantic;
        /// The Prim-Dijkstra weight of the path length from the driver, 0 for a minimum spanning tree and 1 for a shortest-path tree.
        /// Read by the topology of the global router and its estimate and by the clock tree
        /// builders, and by the wire estimate of the timer only under `timing.estimate_tree = shallow`.
        /// Proposed: the references put the best value between 0 and 0.45; 0.70 and above cost wirelength and mean error, see the design page.
        pd_alpha: f64 = 0.45, range(0.0, 1.0), proposed, experimental, semantic;
        /// The steps of the effective-capacitance solve. Every solve runs exactly this
        /// many, with no early exit. Proposed; measured against a converged solve, see the
        /// design page.
        ceff_iterations: i64 = 8, range(1, 100), proposed, experimental, semantic;
        /// Whether the timer times nets as an optimal buffering would leave them: `on` selects,
        /// through the buffered-net model, the nets an optimal buffering would buffer and gives
        /// them the delay and load of the model; hold is then not timed. Read where the timer is
        /// built (`sc-app`); the design-rule check and the stage `buffer` always build with it off.
        /// `off` until the model has been measured on a flow.
        buffered: String = "off", one_of("off", "on"), proposed, experimental, semantic;
        /// How the wire of a selected net reaches the buffered-net model: `tree` its Steiner
        /// tree, `bound` the strip bound of the bounding box of its pins (one pass over the pins,
        /// no tree), for frequent weight updates. Proposed until the harness has decided.
        buffered_wire: String = "tree", one_of("tree", "bound"), proposed, experimental, semantic;
        /// What the buffered-net model is made of: the repeater chain with the side-branch rule,
        /// with the gain depth, with both, or the levels of the clustering of the stage `buffer`, each
        /// timed with the chain. Proposed until the harness has decided.
        buffered_variant: String = "chain_branch", one_of("chain_branch", "chain_gain", "all", "cluster_tree"), proposed, experimental, semantic;
        /// The cost of a side branch on the path of a sink: `free` decouples it at no cost,
        /// `isolate` adds one isolation term per side branch. Proposed until the harness has
        /// decided.
        buffered_branch: String = "free", one_of("free", "isolate"), proposed, experimental, semantic;
        /// The input slew of a repeater of the model: `steady` the slew at which a repeater
        /// repeats itself at its spacing, `limit` its transition limit. Proposed until the harness
        /// has decided.
        buffered_slew: String = "steady", one_of("steady", "limit"), proposed, experimental, semantic;
        /// The levels of a gain tree of the model: `ceil` whole levels, `continuous` without the
        /// jumps at the powers of the gain. Proposed until the harness has decided.
        buffered_depth: String = "ceil", one_of("ceil", "continuous"), proposed, experimental, semantic;
        /// The wire model: `auto` takes `steiner` when every instance of the design is placed
        /// and `none` otherwise (resolved where the timer is built, see `wire_for`), `none` has
        /// no wire, `steiner` builds Steiner trees with unit RC and needs a placed design,
        /// `table` is `steiner` with the estimate from the extraction tables of the library and
        /// the global route (the stored one, else the pattern routes of the placement; needs a
        /// placed design, the tables in the library and `timing.table_tile_um`,
        /// `timing.table_layer_range` when no route is stored).
        wire: String = "auto", one_of("auto", "none", "steiner", "table"), proposed, experimental, semantic;
        /// The side of a `GCell` in um of the pattern routes that give `timing.wire = table` its
        /// occupancy when the design has no stored global route; the value the flow gives
        /// `route.global`. Not above 0: unset (`APP1483` when a table needs it).
        table_tile_um: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
        /// The lowest and the highest routing layer of those routes, as `route.global` takes
        /// them; empty: unset.
        table_layer_range: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// Whether the nets of the clock network take the estimate of `timing.wire = table`
        /// (`true`) or the rates of the wire knobs (`false`).
        table_clock: bool = false, any, proposed, experimental, semantic;
        /// The mode of the clocks: `auto` takes `propagated` once the design has a clock tree
        /// record and `sdc` before it (resolved where the timer is built, see `clocks_for`),
        /// `sdc` takes `set_propagated_clock` of the constraints, `propagated` times every
        /// clock through its network and `ideal` none. The SDC default of a clock is ideal; an
        /// explicit value overrides the constraints.
        clocks: String = "auto", one_of("auto", "sdc", "propagated", "ideal"), proposed, experimental, semantic;
        /// Whether the asynchronous preset and clear arcs of cells (a reset pin to the output
        /// of a register) are delay arcs of the graph. Off, as in the documented default of
        /// OpenSTA (`sta_preset_clear_arcs_enabled`, default 0): the arcs are left out
        /// (`TIM0110`) and a reset path ends at the reset pin.
        preset_clear_arcs: bool = false, any, literature("OpenSTA documentation, Variables, sta_preset_clear_arcs_enabled, default 0"), experimental, semantic;
        /// Whether a path goes on from a bidirectional pin back into its own cell, as through the
        /// pad of a port that the cell drives and reads. Off, as in the documented default of
        /// OpenSTA (`sta_bidirect_inst_paths_enabled`, default 0): the pin is a driver and a
        /// receiver apart (`TIM0114`), a path that the cell drives into the pin ends there or
        /// at the port, and the paths that the port feeds start at the pin. On, the pin is one
        /// vertex, and the loops that this makes are broken (`TIM0103`).
        bidirect_inst_paths: bool = false, any, literature("OpenSTA, include/sta/Variables.hh, bidirect_inst_paths_enabled_, default false; Tcl variable sta_bidirect_inst_paths_enabled"), experimental, semantic;
        /// The most paths a path query returns for one endpoint. A path is the worst path of one
        /// launch tag and one edge at the endpoint, so the number cannot exceed what the endpoint
        /// has. Fixed by convention, not measured.
        paths_per_endpoint: i64 = 1, range(1, i64::MAX), proposed, experimental, semantic;
        /// The rounds of the time borrowing iteration of latches beyond one per latch. A round
        /// is a forward pass and the departures of every latch computed from it; the iteration
        /// stops when a round changes no departure bit for bit. It may take as many rounds as
        /// there are latches (SS92 Theorem 2.9) plus this many, for the slews to settle; a
        /// design whose departures still change then is `TIM0507`. Proposed; measured on the
        /// test pipelines, see the design page.
        latch_iterations: i64 = 16, range(1, i64::MAX), proposed, experimental, semantic;
        /// The most exception states the tags of one update may name, the empty state
        /// included; more is `TIM0512`. Each state splits the tags of the paths in it, so this
        /// bounds the tag slots that timing exceptions add. Proposed; not measured.
        exc_states: i64 = 65536, range(1, i64::MAX), proposed, experimental, semantic;
        /// A debug mode: after each incremental update, a full recompute runs and every value
        /// (`TIM0601`), arc delay and net cache (`TIM0602`) must equal it bit for bit, and the
        /// graph must be that of a fresh build (`TIM0603`, which a topology edit can break). Not
        /// measured: a debug switch.
        check_full: bool = false, any, proposed, experimental, non_semantic;
        /// The spare slots of each level of the graph, as a fraction of its vertices: a level
        /// of `n` vertices gets `ceil(n * level_spare)`. A vertex that a topology edit adds
        /// (a buffer insertion) takes a spare slot of its level; without one it goes to the
        /// overflow list of its level. A renumbering in place gives a level this fraction and
        /// one slot per vertex its overflow list held. Proposed: on an edit trace of
        /// `ibex-small` the time of the whole trace does not change between 0 and 0.25
        /// beyond the noise, see the design page.
        level_spare: f64 = 0.125, range(0.0, 1.0), proposed, experimental, non_semantic;
        /// The overflow, as a fraction of the live vertices of the graph, past which a sync
        /// renumbers the graph in place after a topology edit, keeping every value: the
        /// vertices that topology edits added without a spare slot or moved to another level.
        /// `update_full` renumbers a graph with any overflow. Proposed: see the design page.
        overflow_rebuild: f64 = 0.01, range(0.0, 1.0), proposed, experimental, non_semantic;
        /// The most vertices the cone of one `Timer::evaluate` computes before it stops and
        /// says it is truncated (cut in the order of level, then source pin). A larger cone
        /// shows more of the effect of a move and costs more work; a cone that reaches no
        /// further than the limit gives the committed change exactly, with these exceptions:
        /// a cone that reaches the output of a latch holds its departure (the time borrowing
        /// is not iterated) and says it is truncated; an endpoint with fan-out (a latch data
        /// pin) reads the required times behind it as they are; a buffer with Steiner wires
        /// may differ where equal trees tie, in the levels behind the buffer and in the wire
        /// fallbacks of its two nets. This is the default
        /// of the callers of `evaluate`, which take the cone limit as an argument. Measured on
        /// the cones of resizes of `ibex-small` and of a generated netlist of 200 000 cells: the
        /// share of truncated answers falls from 9.4 percent at 2000 to 1.2 percent at 10 000
        /// (0.4 to 0 percent on the generated netlist), the median time of `evaluate` does not
        /// grow with the limit, and the cones agree with the commits on every endpoint they
        /// reached, see the design page.
        cone_limit: i64 = 10000, range(1, i64::MAX), measured("ibex-small and a generated 200k-cell netlist, release build, resizes evaluated then committed, commit d2fbcac79d, docs/design/timing/timing-speed"), experimental, non_semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the SDF file of `io.write_sdf`. The corners of the three columns are parameters
    /// of the command, because a knob has no free-text kind.
    pub struct SdfKnobs in "sdf" {
        /// The character between the levels of a hierarchical name in the file (the `DIVIDER`
        /// of the header, IEEE Std 1497-2001 5.2.7). A name that has the character in it is
        /// written with a backslash before it. Proposed: `/` is the divider of the flat names
        /// of the database; `.` is the one the standard names as its default and some simulators
        /// expect.
        divider: String = "/", one_of("/", "."), proposed, experimental, semantic;
        /// The unit of every time in the file (the `TIMESCALE` of the header, 5.2.11). A time is
        /// written exactly in this unit, so a coarser unit loses no digits but writes a small
        /// number such as `0.0125` in `1ns`. Proposed: `1ps` is the unit of the timer.
        timescale: String = "1ps", one_of("1ps", "10ps", "100ps", "1ns"), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the timing of high-fanout nets before buffering.
    pub struct HfnKnobs in "timing.hfn" {
        /// The number of load terminals (sink pins and output ports) from which a net is a
        /// high-fanout net: the stage `buffer` builds a tree for it and its estimator gives it the
        /// strip bound of its wire. The value is the owner's choice, not a measurement.
        threshold: i64 = 1000, range(2, i64::MAX), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the wire model.
    pub struct WireKnobs in "wire" {
        /// The routing layers of signal nets, none or two names (a list, because a knob cannot
        /// hold free text): the lowest and the highest routing layer in use, by their names in
        /// the technology file, both included, the way a physical flow names the routing
        /// layers of signal nets. The resistance of a signal wire is computed per segment on
        /// the lowest horizontal and the lowest vertical layer in use, with the via stacks
        /// between them and down to the pin layer; none takes the routing layers above the
        /// lowest one, which holds the pins. The capacitance is the mean over the layers in
        /// use; none is the table of the kit by net length, or, for a kit with none, the mean
        /// over every routing layer. Proposed; the measurements are on the design page
        /// "Extraction".
        signal_layer_range: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The same for the nets of the clock network that have a wire model (the analogue of
        /// the clock routing layers of a physical flow): the unit resistance and capacitance
        /// are the mean over the layers in use, with no via stack. None, with no
        /// `wire.clock_r_kohm_per_um` and `wire.clock_c_ff_per_um`, takes the capacitance from
        /// the clock row of the kit (one rate per um of Steiner length, fitted to routed clock
        /// nets) and the resistance per um of the lowest horizontal and the lowest vertical
        /// routing layer above the pin layer; no `wire.signal_` knob changes them. A kit with
        /// no clock row takes the rates per um of the signal estimate, with the note `TIM0463`.
        /// The nets of an ideal clock have no wire. Proposed; the measurements are on the
        /// design page "Extraction".
        clock_layer_range: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// Resistance of signal nets in kOhm per um, in place of the resistance per segment
        /// of the layers (the analogue of the signal wire RC of a physical flow): one rate for
        /// both directions and no via stack. -1 is unset. It and `wire.signal_c_ff_per_um` are
        /// independent; both set exclude `wire.signal_layer_range` (`TIM0418`). The value is a
        /// rate per um of the detoured length: a signal net carries it times the detour factor
        /// of its sink count (`wire.signal_detour_by_sinks`, the kit's factors when the knob
        /// gives none; the row `1:1` makes it a rate per um of Steiner length). Proposed.
        signal_r_kohm_per_um: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
        /// Capacitance of signal nets in fF per um, in place of the table of the kit and of
        /// the layer mean; -1 is unset. A rate per um of the detoured length, as
        /// `wire.signal_r_kohm_per_um`. Proposed.
        signal_c_ff_per_um: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
        /// The capacitance per um of signal nets by their Steiner length from the table of the
        /// kit: `auto` reads the table of the library when it has one (a note, `TIM0442`, when
        /// it has none), `none` takes the layer mean on purpose. An explicit
        /// `wire.signal_c_ff_per_um` or a `wire.signal_layer_range` is the user's choice and
        /// takes the place of the table for every length (they compose by precedence: the
        /// explicit value or the layer mean of the range, never the table). Clock nets never
        /// read it. Proposed.
        signal_c_table: String = "auto", one_of("auto", "none"), proposed, experimental, semantic;
        /// The capacitance in fF of the stub of each sink pin of a signal net: wire
        /// capacitance between the place of the pin in the Steiner tree and the pin (the pin
        /// access), added to the wire of the tree whatever its length. It is wire capacitance,
        /// not pin capacitance. The default 0 is no stub. The value of a kit comes from a fit
        /// of an estimate or an extraction per net (`cargo xtask wire-rc-fit`). Clock nets have
        /// no stub. Proposed.
        signal_c_sink_ff: f64 = 0.0, range(0.0, 1.0e9), proposed, experimental, semantic;
        /// The detour factor of signal nets by their number of sinks: rows `SINKS:FACTOR` (the
        /// lowest sink count of a class, starting at 1 and increasing, and the routed length
        /// over the Steiner length of the routed nets of that class), such as
        /// `["1:1.0", "4:1.05", "17:1.1"]`. A row holds up to the next one. The estimate
        /// multiplies the Steiner length of a signal net by the factor of its sink count before
        /// the length becomes resistance and capacitance, and reads the tables by length at the
        /// product. None takes the factors of the kit (the table file of the library, fitted
        /// with `cargo xtask wire-fit`); a kit with none takes the default, the factor 1 for
        /// every net, with the note `TIM0449`. The row `1:1` is the factor 1 by choice. A
        /// malformed row is `TIM0450`. Clock nets never read it. Proposed.
        signal_detour_by_sinks: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The rise of the capacitance per um of signal nets with the wire density, in fF: the
        /// capacitance per um of the detoured length is the rate of the kit, the layer mean or
        /// the explicit value, plus this slope times the density of wire around the net, in um
        /// of wire per square um. A routed wire couples to its neighbours on the same layer, so
        /// its capacitance per um is higher where more tracks are used. The density is the RUDY
        /// demand of the placed signal nets, read over the box of the pins of the net from one
        /// map that the timer makes when it is built (the half perimeter of each net spread over
        /// its pin box, on tiles of `wire.signal_density_tile_um`). A slope is tied to that
        /// spreading, to the tile and to the placement the map was made from: fit it with its
        /// tile. -1 is unset: no term, no map, the capacitance per um is the same at every
        /// density, with the note `TIM0452`. A value above 0 needs the tile (`TIM0454`). A value
        /// below 0 other than -1, or not finite, is `TIM0453`. Clock nets never read it.
        /// Proposed.
        signal_c_slope_ff: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
        /// The side of a tile of the wire density map in um, read only when
        /// `wire.signal_c_slope_ff` is above 0, which then needs it (`TIM0454`); -1 is unset.
        /// The map spreads the half perimeter of each net over the box of its pins, so for a net
        /// smaller than a tile the density scales with the tile: a slope is only meaningful with
        /// the tile it was fitted at, on a placement made like the one the map is made from.
        /// A map of more than 2^24 tiles is `GRD0003`; use a larger tile. Proposed.
        signal_density_tile_um: f64 = -1.0, range(-1.0, 1.0e6), proposed, experimental, semantic;
        /// Resistance of the nets of the clock network in kOhm per um of Steiner length, in
        /// place of the layer range, the clock row of the kit and the resistance of the layers
        /// (see `wire.clock_layer_range`); -1 is unset. Both this and `wire.clock_c_ff_per_um`
        /// are set or neither, and a value excludes `wire.clock_layer_range`. Proposed.
        clock_r_kohm_per_um: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
        /// Capacitance of the nets of the clock network in fF per um of Steiner length; see
        /// `wire.clock_r_kohm_per_um`.
        clock_c_ff_per_um: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
    }
}

/// The wire model `timing.wire = auto` resolves to: `steiner` when every instance is placed,
/// `none` otherwise. The one rule of the timer, the served views and the design-rule knobs.
#[must_use]
pub fn wire_for(placed: bool) -> &'static str {
    if placed { "steiner" } else { "none" }
}

/// The wire model of a command that always times with wires (`io.write_spef`, `cts.refine`):
/// `table` when the knob says so, else `steiner`, whatever else the knob says.
#[must_use]
pub fn wired(wire: &str) -> &'static str {
    if wire == "table" { "table" } else { "steiner" }
}

/// The clock mode `timing.clocks = auto` resolves to: `propagated` when the design has a clock
/// tree record (its clock network is built, so the clocks have latency), `sdc` otherwise. The
/// one rule of every timer.
#[must_use]
pub fn clocks_for(has_tree: bool) -> &'static str {
    if has_tree { "propagated" } else { "sdc" }
}

impl TimingKnobs {
    /// The knobs of a design-rule check or repair: the wire model only when positions exist
    /// ([`wire_for`] of `placed`), and the delays and slews from the Liberty
    /// tables (`correlate`): gain mode hides the overloaded nets behind an ideal tree, and a
    /// design-rule check must see the slew of an overloaded driver. The stage calculation
    /// of the trees and the repair (`Timer::stage_calc`) takes the mode of the timer.
    #[must_use]
    pub fn for_drc(&self, placed: bool) -> TimingKnobs {
        let mut tk = self.clone();
        // `table` is the wire model of a placed design: the check sees the wires the timer does.
        let wire = if placed && self.wire == "table" {
            "table"
        } else {
            wire_for(placed)
        };
        wire.clone_into(&mut tk.wire);
        "correlate".clone_into(&mut tk.delay_calc);
        tk
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobClass, KnobValue, Knobs};

    use super::*;

    #[test]
    fn grain_default() {
        let defs = TimingKnobs::defs();
        assert_eq!(defs[0].name, "timing.grain");
        assert_eq!(defs[0].default, KnobValue::Int(4));
        assert_eq!(defs[0].class, KnobClass::NonSemantic);
        assert_eq!(TimingKnobs::default().grain, 4);
    }

    #[test]
    fn the_estimate_tree_is_measured_and_the_router_knobs_stay_proposed() {
        use craft_api::knob::Provenance;
        let defs = TimingKnobs::defs();
        let get = |n: &str| defs.iter().find(|d| d.name == n).unwrap();
        // The tree of the estimate: measured against the routed and extracted sky130 Ibex, see
        // the design page.
        let e = get("timing.estimate_tree");
        assert_eq!(e.default, KnobValue::Str("min_length".to_owned()));
        let Provenance::Measured(on) = &e.provenance else {
            panic!("{:?}", e.provenance)
        };
        assert!(
            on.contains("sky130 ibex.minimal routed and extracted"),
            "{on}"
        );
        assert!(
            on.contains("wire delay, sink slew and mean endpoint slack error"),
            "{on}"
        );
        assert!(on.contains("design/timing/steiner-trees"), "{on}");
        assert_eq!(e.class, KnobClass::Semantic);
        assert!(e.check(&KnobValue::Str("shallow".to_owned())).is_ok());
        assert!(e.check(&KnobValue::Str("pd".to_owned())).is_err());
        assert_eq!(TimingKnobs::default().estimate_tree, "min_length");
        // The knobs of the router topology (and of the estimate under `shallow`).
        let (d, a) = (get("timing.pd_degree"), get("timing.pd_alpha"));
        assert_eq!(d.default, KnobValue::Int(11));
        assert_eq!(a.default, KnobValue::Float(0.45));
        // Not `measured`: the placed-Ibex data do not separate the values, see the design page.
        assert_eq!(d.provenance, Provenance::Proposed);
        assert_eq!(a.provenance, Provenance::Proposed);
        assert_eq!(d.class, KnobClass::Semantic);
        let k = TimingKnobs::default();
        assert_eq!((k.pd_degree, k.pd_alpha), (11, 0.45));
        assert!(d.check(&KnobValue::Int(1)).is_err());
        assert!(a.check(&KnobValue::Float(1.5)).is_err());
    }

    #[test]
    fn speed_knob_provenance_follows_the_measurements() {
        use craft_api::knob::Provenance;
        let defs = TimingKnobs::defs();
        let get = |n: &str| defs.iter().find(|d| d.name == n).unwrap();
        // Measured, with the evidence on `design/timing/timing-speed`.
        for (n, v) in [
            ("timing.cone_limit", KnobValue::Int(10000)),
            ("timing.grain", KnobValue::Int(4)),
        ] {
            let d = get(n);
            assert_eq!(d.default, v, "{n}");
            assert!(matches!(d.provenance, Provenance::Measured(_)), "{n}");
        }
        // The edit trace did not tell the values apart: they stay proposed.
        for n in ["timing.level_spare", "timing.overflow_rebuild"] {
            assert_eq!(get(n).provenance, Provenance::Proposed, "{n}");
        }
        // `timing.f32` is registered only when it is measured faster.
        assert!(defs.iter().all(|d| d.name != "timing.f32"));
    }

    #[test]
    fn delay_calc_default_and_choices() {
        let defs = TimingKnobs::defs();
        let d = defs.iter().find(|d| d.name == "timing.delay_calc").unwrap();
        assert_eq!(d.default, KnobValue::Str("correlate".into()));
        assert_eq!(d.class, KnobClass::Semantic);
        assert_eq!(TimingKnobs::default().delay_calc, "correlate");
        for v in ["correlate", "gain"] {
            assert!(crate::delay::DelayMode::from_knob(v).is_some(), "{v}");
        }
    }
}
