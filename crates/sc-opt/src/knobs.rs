//! The knobs of the buffering stage.

craft_api::knobs! {
    /// Knobs of the design-rule stage.
    pub struct OptKnobs in "opt" {
        /// The buffers the stage `buffer` may insert, as library cell names. Empty takes every
        /// buffer of the library set (by function) that Liberty `dont_use`, `synth.dont_use`
        /// and the special-purpose flags do not exclude. An entry that is no cell is
        /// `OPT0002`, one that is no buffer `OPT0020`, and an empty result `OPT0001`.
        buffers: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The largest load per input capacitance that a cluster of one stage of the largest
        /// buffer may have; it sets the size of the clusters, not the choice of the buffer. 0 takes
        /// `map.gain`.
        fanout_gain: f64 = 0.0, range(0.0, 1.0e6), proposed, experimental, semantic;
        /// The largest fanout of a net in `fanout_load` units: the limit of a driver that has
        /// none from the constraints or the library, and a cap on a stage of a tree on top of
        /// them. 0 sets none.
        max_fanout: i64 = 0, range(0, 1_000_000_000), proposed, experimental, semantic;
        /// Sinks with a slack in ps below this value are critical, in mode `full`.
        critical_slack: f64 = 0.0, range(-1.0e12, 1.0e12), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the stage `buffer`.
    pub struct OptBufferKnobs in "opt.buffer" {
        /// Which nets get a tree: `drc` the nets that break a design rule, `threshold` the
        /// nets at `timing.hfn.threshold`, `full` both with critical sinks near the root.
        mode: String = "threshold", one_of("drc", "threshold", "full"), proposed, experimental, semantic;
        /// Where the sinks are taken from: `placed` the trial placement, `logical` every sink
        /// at the driver.
        topology: String = "placed", one_of("placed", "logical"), proposed, experimental, semantic;
        /// The tree builder: `cluster` clusters sinks along a Steiner tree, `vg` runs a
        /// dynamic program on moderate nets.
        builder: String = "cluster", one_of("cluster", "vg"), proposed, experimental, semantic;
        /// The most sinks of a net that the dynamic program takes.
        dp_sinks: i64 = 64, range(1, 1_000_000), proposed, experimental, semantic;
        /// The step in um between the candidate positions of the dynamic program.
        dp_step_um: f64 = 20.0, range(0.001, 1.0e9), proposed, experimental, semantic;
        /// Candidate positions are the critical length of the buffers over this number apart, at
        /// least `dp_step_um`; 0 uses `dp_step_um` alone.
        dp_segments: i64 = 16, range(0, 1000), proposed, experimental, semantic;
        /// The percent by which the repair stays below a transition limit, so that it overfixes
        /// (`-slew_margin` of the reference repair command, default 0).
        slew_margin: f64 = 0.0, range(0.0, 99.0), proposed, experimental, semantic;
        /// The percent by which the repair stays below a capacitance limit, so that it overfixes
        /// (`-cap_margin` of the reference repair command, default 0).
        cap_margin: f64 = 0.0, range(0.0, 99.0), proposed, experimental, semantic;
        /// The share of a limit that a built stage may use.
        limit_share: f64 = 0.9, range(0.01, 1.0), proposed, experimental, semantic;
        /// Whether a net whose fixed module-port boundaries exceed one buffer stage gets a new
        /// output port on the module (port punching) instead of leaving the fixed loads over their limit (`OPT0024`).
        punch: bool = true, any, proposed, experimental, semantic;
        /// The most terminals of one level of a segment that the clustering orders along their
        /// Steiner tree; a level with more is ordered along a Hilbert curve over their places
        /// (`n log n`, no tree). Proposed: above it the tree builder takes seconds per level,
        /// see the design page "Sizing and buffering".
        curve_terms: i64 = 8192, range(1, i64::MAX), proposed, experimental, semantic;
        /// Under `select = threshold` the tree step also takes the nets that the step model of
        /// the remap prices as an ideal buffer tree (pin load above `timing.gain_target` times
        /// the gain unit of the family of the driver) and builds their trees for the required
        /// times of their sinks (`OPT0150`).
        timing_trees: bool = true, any, proposed, experimental, semantic;
        /// Under `select = threshold` the tree step takes every net that misses its required
        /// time in the step model of the remap (the slack of its driver pin there is below
        /// `opt.critical_slack`) and whose pin load is above `timing.gain_target` times the
        /// gain unit of the largest cell of the sizing family of its driver, or that has more
        /// than `gain_fanout` sinks (`OPT0297`). The tree holds the driver and every buffer
        /// to `gain_fanout`, and each level keeps the most critical sinks on its input net,
        /// as many as fit with the buffer inputs of the others; a buffer is the smallest
        /// within the limits. This selection takes the place of the one of `timing_trees`.
        /// Off by default: in the flow from RTL the achieved period after the placed
        /// optimisation is within the spread of the runs with it (design page "Sizing and
        /// buffering").
        gain_trees: bool = false, any, proposed, experimental, semantic;
        /// The most sinks of a net that `gain_trees` leaves without a tree, and the fanout
        /// limit of the driver and of each buffer of such a tree (under `limit_share`, like
        /// every limit). The default is that of the fanout bound of the published command.
        /// A level tries one cut of its terminals for each count below the bound, so the
        /// range is small.
        gain_fanout: i64 = 10, range(2, 64), literature("abc-repo (the command buffer: at most 10 fanouts by default)"), experimental, semantic;
        /// Whether the stage ends with the setup repair on its trial placement: the moves of the
        /// phase `setup` of `optimize`, timed with the Steiner wires of the trial, so the netlist
        /// leaves synthesis sized for the wires of the trial placement.
        setup: bool = false, any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of `opt.rebuffer` (those of the trees are the stage `buffer`).
    pub struct OptRebufferKnobs in "opt.rebuffer" {
        /// The root of a tree with more leaves than `opt.buffer.dp_sinks` is planned with its
        /// critical sinks and clusters of the others as terminals. Off, such a root keeps its
        /// tree and only the small subtrees below it are rebuffered.
        isolate: bool = true, any, proposed, experimental, semantic;
        /// Only the roots whose slack is below 0 are rebuffered; a root with a slack of 0 or
        /// more keeps its tree (`OPT0146`). Off, every root is planned.
        failing_only: bool = false, any, proposed, experimental, semantic;
        /// The area bound per gain: a tree wider than the old tree is kept only when the
        /// required time it gains at the root is at least this many unit delays for each unit
        /// width it adds (`OPT0145`). The unit width is that of the narrowest usable buffer, the
        /// unit delay its stage delay driving ten times its own input capacitance at the target
        /// slew of the buffer list. 0 sets no bound. The stall step of the setup repair reads
        /// `opt.repair_timing.stall_area_bound` instead.
        area_bound: f64 = 0.0, range(0.0, 1.0e6), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the design-rule repair `repair_design`.
    pub struct OptRepairDesignKnobs in "opt.repair_design" {
        /// The longest wire in um from a driver or a repeater to a load; a longer one gets
        /// repeaters. 0 sets none.
        max_wire_length_um: f64 = 0.0, range(0.0, 1.0e9), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of `opt.repair_timing`.
    pub struct OptRepairTimingKnobs in "opt.repair_timing" {
        /// The slack in ps that every endpoint of a setup repair step is repaired to: the
        /// endpoints below it are walked worst first, each until its slack reaches it, and once
        /// no slack is below zero the stop rule judges progress by the sum of the slacks below
        /// it. It acts from the first
        /// pass, but an endpoint is only worked past zero when the repair brings it there, so a
        /// run whose endpoints all stay below zero gives the result of no margin. The phase
        /// `restructure` reads the same margin: a design meets its timing there when its worst
        /// slack is at or above it, so its rounds and repair rounds go on from zero to the
        /// margin. 0 is no margin, the default of the setup margin of the published command.
        setup_margin: f64 = 0.0, range(0.0, 1.0e12), literature("openroad repair_setup -setup_margin default"), experimental, semantic;
        /// The passes a phase of the setup repair may make without improving its best state
        /// (the worst slack, then the total negative slack, then the total below the margin)
        /// before it stops (`OPT0144`): the stop of a search after a number of iterations
        /// without an improvement of the best solution. The default is the 1000 passes the
        /// published search makes before its own stop may act.
        patience: i64 = 1000, range(1, 100_000_000), literature("hertz-tabu (the rule); openroad-rsz-setup-code (1000: no stop before pass 1000, terminateProgress)"), experimental, semantic;
        /// The most passes of one phase of the setup repair (`OPT0142`): a bound on the work, in
        /// passes, whatever the progress.
        max_passes: i64 = 20_000, range(1, 100_000_000), proposed, experimental, semantic;
        /// The band of the worst slack, in percent of the shortest clock period, in which a pass
        /// of the setup repair is also kept when it raises the total negative slack: the worst
        /// slack may end at most this far below the highest worst slack of the phase. The best
        /// state of a phase, which its patience counts, follows the same band, and so do the
        /// revisit of a stuck worst endpoint and the judge of a stall round (`stall_rounds`). The rule is that of the published batch policy
        /// (`checkpoint_wns_tolerance_period_pct`, 0.02 there); the default is wider, from the
        /// measured drops of the worst slack of the passes the exact rule takes back (design
        /// page of the engine). 0 keeps a pass only at an equal or greater worst slack, and so
        /// does a design with no clock of a finite period, which has no period to take a share of.
        wns_band_pct: f64 = 0.15, range(0.0, 100.0), proposed, experimental, semantic;
        /// The passes in a row at one endpoint of the main phase of the setup repair that do not
        /// improve it before it is left (`OPT0125`): `decreasing_slack_max_passes_` of the
        /// published search.
        stuck_passes: i64 = 50, range(1, 100_000), literature("openroad-rsz-setup-code (decreasing_slack_max_passes_ 50)"), experimental, semantic;
        /// How often the main phase of the setup repair goes back to a worst endpoint it left
        /// stuck, once the slack of that endpoint has moved by more than the band of the worst
        /// slack (`wns_band_pct`) since it was left (`OPT0148`). 0 never goes back.
        revisits: i64 = 4, range(0, 100_000), proposed, experimental, semantic;
        /// How often in a row the main phase of the setup repair starts again at a worst
        /// endpoint it would leave stuck and park, from the checkpoint it went back to and
        /// with the moves it took back on the tabu list, so it makes other moves (`OPT0231`).
        /// A kept pass sets the count to 0. A search that ends there for a stall round
        /// (`stall_rounds`) is not started again. 0, the default, leaves the endpoint at once
        /// (the published search): the retry gains period at targets that are missed and costs
        /// area and run time there (design page of the engine).
        retries: i64 = 0, range(0, 100_000), literature("hertz-tabu (the tabu list: a move taken back is not made again)"), experimental, semantic;
        /// The window of the worst slack, in percent of the shortest clock period, in which the
        /// setup repair works while the worst slack is below the margin: an endpoint other than
        /// the one that follows the worst endpoint is repaired only up to this far above the
        /// worst slack, and one already above it costs no pass (`OPT0153`). The achieved period
        /// is set by the worst slack, so a repair further above it adds area for no period; the
        /// endpoints within the window are the critical ones [@singh88]. The endpoint that
        /// follows the worst has the margin as its goal, so a target that is met ends with
        /// every endpoint at the margin. A window as wide as the worst violation leaves
        /// no endpoint out, and so does a design with no clock of a finite period.
        crit_window_pct: f64 = 1.0, range(0.0, 1.0e6), measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of the engine"), experimental, semantic;
        /// How often the setup repair rebuffers where it stalled: when the main phase leaves the
        /// worst endpoint stuck, the phase ends on its best state, the trees of the roots below
        /// slack 0 are rebuilt by the pass `rebuffer` under `stall_area_bound` and the repair
        /// starts again (`OPT0147`). A round is judged as the best state of a phase is, with the
        /// band `wns_band_pct`: it is taken back when it ends with a worst slack below the band,
        /// with a worst slack that is lower inside the band and no higher total negative slack,
        /// with a lower total at the same worst slack, or with more design-rule violations
        /// that the design-rule repair does not mend (`OPT0255`, `OPT0242`).
        /// 0 never rebuffers. A step that places its changed cells
        /// does not rebuffer, since the rebuffer places its buffers off the sites (`OPT0149`).
        stall_rounds: i64 = 2, range(0, 1000), proposed, experimental, semantic;
        /// The area bound per gain of the rebuffer where the setup repair stalled, in the units
        /// of `opt.rebuffer.area_bound`: unit delays gained per unit width added.
        stall_area_bound: f64 = 0.5, range(0.0, 1.0e6), proposed, experimental, semantic;
        /// The most rounds of the phase `hold` of `optimize` (its `max_rounds` default).
        hold_rounds: i64 = 40, range(1, 100_000), proposed, experimental, semantic;
        /// How far in ps an endpoint may end below its floor in the do-no-harm guards of the phase
        /// `hold`: the floor of a setup or hold endpoint is the lower of its slack at the start of
        /// the command and zero. A new buffer or a resize shifts the load on the other sinks of a
        /// net, and the endpoints behind them, by 0.00002 to 5 ps (measured on `ibex.minimal`
        /// and `ibex.full`); with 0 every such shift undoes the round. The default is a decision
        /// of the owner, not a published value. A negative value is `OPT0070`.
        ripple_ps: f64 = 0.5, range(-1.0e12, 1.0e12), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of `opt.remap_timing`.
    pub struct OptRemapTimingKnobs in "opt.remap_timing" {
        /// Whether the command remaps. On by default. Off: the command changes nothing and says
        /// so in its output.
        enabled: bool = true, any, proposed, experimental, semantic;
        /// The most rounds: a cost cap, not a target. A round that does not improve the worst
        /// slack is undone and ends the loop earlier (`OPT0080`); `OPT0082` says the cap ended
        /// rounds that still gained.
        rounds: i64 = 4, range(1, 64), measured("ibex.minimal, cv32e40p.default, serial_link.default sky130: rounds 5 and later end with OPT0080 or leave the judged period as it is, see the design page"), experimental, semantic;
        /// Whether one area remap of the cells the kept rounds made follows the rounds, under
        /// the required times of the worst slack the rounds reached.
        area_remap: bool = true, any, proposed, experimental, semantic;
        /// The arrival-driven forms a region of a critical round is also covered in when its
        /// cover misses a required time: `none` (only the form the netlist has), `balance`
        /// (also with its AND trees built again by the arrivals of their inputs) or `sop` (also
        /// that, and with the nodes on its late paths as balanced sums of products of their
        /// cuts). The cover with the highest worst output slack is taken. The area remap has
        /// one form only. `sop` is the default: in the measurement the median of the worst
        /// slack after legalisation is better with it at every missed point (design page
        /// "Mapping with timing"). The form `sop` is that of mishchenko11 (delay optimisation
        /// by SOP balancing).
        decompose: String = "sop", one_of("none", "balance", "sop"), measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of mapping with timing"), experimental, semantic;
        /// The most rounds in a row that run on a doubled critical band. A round that makes no
        /// edit, or that does not improve the worst slack and is undone, changes nothing, so
        /// the same round would be made again: the next round takes the gates within twice the
        /// epsilon of `map.critical = wns_range` (`OPT0241`), from the same state. It counts
        /// against `rounds` and is kept or undone like any round; a kept round puts the band
        /// back. 0 ends the rounds on such a round. With another `map.critical` the band has
        /// no width to double and the knob is not read.
        widen: i64 = 1, range(0, 8), measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of mapping with timing"), experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the phase `restructure` of `optimize`.
    pub struct OptRestructureKnobs in "opt.restructure" {
        /// Whether the preset of the stage `placed` of `optimize` has the phase `restructure`
        /// after `setup`. On by default: at a missed target the worst slack after legalisation
        /// is better with the phase and never worse in the measurement, for cell area and for
        /// the run time and memory of more setup repairs (design page). A design that meets its
        /// timing is not changed. A phase named in `phases` runs whatever this knob says.
        enabled: bool = true, any, measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of the placed restructuring"), experimental, semantic;
        /// The most rounds: a cost cap, not a target. A round is the covers of the critical
        /// regions and one run of the design-rule repair and of the setup repair on them; a
        /// round that the placed timer does not judge better after its repair is taken back and
        /// ends the rounds earlier (`OPT0160`, or `OPT0167` for the design rules); `OPT0162`
        /// says the cap ended rounds that still gained. The default is the cap at which most
        /// measured runs end by themselves on a round that does not gain (design page).
        rounds: i64 = 8, range(1, 64), measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, 8 against 4 with repair_rounds 6 against 3: the median pair is no slower at the three missed points and no met point changes, see the design page of the placed restructuring"), experimental, semantic;
        /// The band of the worst setup slack, in percent of the shortest clock period: the
        /// gates whose slack is below zero and at most this far above the worst slack seed the
        /// regions of a round, and an output of a region above the band is covered for area.
        /// 0 takes the gates at the worst slack only, and so does a design with no clock of a
        /// finite period. The default is measured: of 2, 1, 0.5, 0.25 and 0.1 it is the widest
        /// band that gains at each missed point for less than 3 % of cell area (design page).
        band_pct: f64 = 0.25, range(0.0, 100.0), measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of the placed restructuring"), experimental, semantic;
        /// The cost bound of one region: a larger region is cut. The cost of a gate is one plus
        /// its pins, so the default gives regions of about seven cells. It also bounds the
        /// memory of a wave of regions, as `map.region_cost` does for the remap of synthesis
        /// (design page "Restructuring on the placed netlist", which states the memory of the
        /// phase).
        region_cost: i64 = 60, range(1, 100_000_000), proposed, experimental, semantic;
        /// Whether a region whose cover misses a required time is also covered in its
        /// sum-of-products form: the nodes on its late paths as balanced sums of products of
        /// their cuts, which moves a late input up through a chain of selects. Off, the
        /// arrival-driven form is the one with the AND trees built again.
        sop: bool = true, any, literature("mishchenko11 (delay optimisation by SOP balancing)"), experimental, semantic;
        /// Whether the cells a round makes are sized in the transaction of their splice, before
        /// the repair of the round: each takes the smallest cell of its sizing family that
        /// holds `timing.gain_target` at the input capacitance of the pins it drives, the
        /// deepest cell first (the sizing of the synthesis remap, `OPT0291`). Off, a cover
        /// leaves the smallest cell of each function and the repair of the round sizes it.
        size_new: bool = false, any, literature("Sutherland, Sproull and Harris, Logical Effort, 1999: a stage sized to the target gain at its load"), experimental, semantic;
        /// Whether a round that is not kept is run once more on the regions that ended faster:
        /// the delay through each spliced region, from its most critical leaf to its most
        /// critical root, is read on the placed timer before the covers and after the repair,
        /// the round is taken back, and its second run covers only the cells of the regions
        /// whose delay did not rise (`OPT0292`). The second run is judged as a round is. It
        /// replaces the second run without the arrival-driven forms. On by default: a round
        /// that is not kept has about as many regions that ended faster as slower, its second
        /// run on the faster ones is kept in most cases, and without it one such round ends
        /// the rounds while later rounds still gain (design page).
        region_judge: bool = true, any, measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of the placed restructuring"), experimental, semantic;
        /// Whether the judge of a round and of a repair round also keeps it for its total
        /// negative slack: a round whose worst slack ends at most
        /// `opt.repair_timing.wns_band_pct` of the shortest clock period below the highest
        /// worst slack at the start of a round of the phase, and whose total negative slack is
        /// higher than before it, is kept and the rounds go on (`OPT0298`, `OPT0299`). Off, a
        /// round is kept for its worst slack alone (a rise beyond the band) or for a design
        /// that meets. On by default: the worst of five perturbed periods of a missed point is
        /// closer to the others with it, no median is slower, the cell area is the same and
        /// no met point is lost (design page).
        judge_total: bool = true, any, measured("ibex.minimal, ASAP7 and sky130, see the design page of the placed restructuring"), experimental, semantic;
        /// The most repair rounds after the rounds: a cost cap, not a target. A repair round
        /// runs the design-rule repair and the setup repair once more on the design as it is,
        /// with nothing changed before them, and is kept when the placed timer judges it better
        /// as it judges a round (`OPT0256`); the first one that is not ends them (`OPT0257`, or
        /// `OPT0258` for the design rules). A call of the setup repair ends on the state of its
        /// search, so a new call can gain where the last one stopped. 0 runs none. No repair
        /// round runs on a design that meets its timing. Each kept round costs about one run of
        /// the phase `setup` and some cell area; the default bounds that cost (design page).
        repair_rounds: i64 = 6, range(0, 64), measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, 6 against 3 with rounds 8 against 4: the median pair is no slower at the three missed points and no met point changes, see the design page of the placed restructuring"), experimental, semantic;
        /// Whether a repair round first builds the buffer trees of the roots below slack 0
        /// again (`OPT0262`): the body of the pass `rebuffer` on those roots with no area bound,
        /// before the design-rule repair and the setup repair of the round. The buffer move of
        /// the setup repair plans one net and leaves the buffers behind it as they are, so
        /// after a search a tree is a chain of single moves; the dynamic program builds it for
        /// the required time at its driver. The judge of the round keeps or takes back the
        /// trees with the repair. The step reads `opt.rebuffer.isolate` and
        /// `opt.buffer.dp_sinks` as the pass `rebuffer` does, and never
        /// `opt.rebuffer.area_bound`. Off, a repair round changes nothing before its repair.
        repair_rebuffer: bool = true, any, measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130: the worst slack after legalisation is higher in all fifteen runs at the three missed points and the met points are the same, see the design page of the placed restructuring"), experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the phase `recovery` of `optimize`.
    pub struct OptRecoveryKnobs in "opt.recovery" {
        /// Whether the presets of the stages of `optimize` have the phase `recovery` as their
        /// last phase. On by default: in the measurement the cell area at the end of the flow is
        /// lower with the phase at every point, met or missed, and the worst slack of a missed
        /// point is no worse in the median, for the run time of the phase (design page). A
        /// design that meets its timing gives its slack above
        /// `opt.repair_timing.setup_margin` away for area. A phase named in `phases` runs
        /// whatever this knob says.
        enabled: bool = true, any, measured("ibex.minimal, ASAP7 and sky130, see the design page of the placed area recovery"), experimental, semantic;
        /// The most passes: a cost cap, not a target. A cell goes one size down in a pass,
        /// and up to four in the pass after one that kept its step with room to spare; the
        /// passes end earlier when one takes no cell. `OPT0175` says the cap ended passes
        /// that still took cells.
        max_passes: i64 = 16, range(1, 1000), proposed, experimental, semantic;
        /// Whether the phase `recovery` first runs the pass `recover_buffers`: every plain
        /// buffer that the removal may take (not on the clock network, not marked, not named
        /// by a constraint, not fixed, not inserted by the hold repair), whose output has
        /// slack and whose loads fit `opt.max_fanout` where that is set is taken out, and stays out when the placed timer is no worse without it
        /// (the setup figures below `opt.repair_timing.setup_margin`, the design rules on the
        /// nets around it, the hold endpoints). The area recovery that follows steps cells
        /// down in size and removes none. At most `max_passes` passes.
        buffers: bool = true, any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the sizing steps of the placed optimisation: the band sizing before the setup
    /// search and the setup sizing after it.
    pub struct OptSizingKnobs in "opt.sizing" {
        /// Whether the phase `setup` of `optimize` at the stage `placed` runs the pass
        /// `size_setup` after its search, and the search once more when the pass kept a
        /// resize. A design with no endpoint below `opt.repair_timing.setup_margin` after
        /// the search is left as it is. With `legalize_changed` the pass places the cells it
        /// resized on free sites and keeps its result only when the placed design keeps the
        /// gain (`OPT0252`), so the second search starts from a legal placement.
        enabled: bool = false, any, proposed, experimental, semantic;
        /// The most passes: a cost cap, not a target. The passes end earlier when one keeps
        /// no resize or no endpoint is below the margin.
        max_passes: i64 = 6, range(1, 1000), measured("most of the gain of the worst slack comes in the first six passes, see the design page of the optimisation engine"), experimental, semantic;
        /// Whether `optimize` at the stage `placed` runs the pass `size_band` before each of
        /// its setup searches: the one of the phase `setup` and the one of each round of the
        /// phase `restructure`. The pass sizes the cells on the worst paths of the endpoints
        /// in the band of the worst setup slack. A design with no endpoint below
        /// `opt.repair_timing.setup_margin` is left as it is.
        band: bool = true, any, measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of the optimisation engine"), experimental, semantic;
        /// The band of the worst setup slack that the pass `size_band` works on, in percent
        /// of the shortest clock period: the endpoints at most this far above the worst slack
        /// and below `opt.repair_timing.setup_margin`. A pass is judged on the total slack of
        /// those endpoints below the top of the band. With 0, or with no clock of a finite
        /// period, there is no band and the pass sizes no cell (`OPT0274`).
        band_pct: f64 = 5.0, range(0.0, 100.0), proposed, experimental, semantic;
        /// The most passes of `size_band`: a cost cap, not a target. The passes end earlier
        /// when one keeps nothing, when no endpoint is below the setup margin or when the
        /// worst slack stops rising (`band_min_gain_pct`).
        band_passes: i64 = 40, range(1, 1000), measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of the optimisation engine"), experimental, semantic;
        /// The most steps up of its size family that a cell of the band is offered in a pass
        /// of `size_band`, the nearest in size first. 1 offers the next larger cell only.
        band_rungs: i64 = 8, range(1, 1000), proposed, experimental, semantic;
        /// Whether a pass of `size_band` also offers a driver and its sink on a worst path of
        /// the band as one move.
        band_joint: bool = false, any, proposed, experimental, semantic;
        /// The least number of sinks of a net of a worst path of the band that the pass
        /// `size_band` offers a split: the sinks whose slack is above the band go behind one
        /// new buffer at the driver and the sinks of the band stay on the driver. 0 splits no
        /// net. A step that places its cells splits none (`OPT0273`).
        band_isolate: i64 = 0, range(0, 1_000_000), proposed, experimental, semantic;
        /// The least rise of the worst slack over the last `band_gain_passes` passes of
        /// `size_band` that lets its passes go on, in percent of the shortest clock period.
        /// When those passes together raise the worst slack by less, the passes end: the
        /// worst slack sets the achieved period and each pass costs its cones. 0 sets no
        /// floor.
        band_min_gain_pct: f64 = 0.15, range(0.0, 100.0), proposed, experimental, semantic;
        /// The number of passes of `size_band` that the floor `band_min_gain_pct` reads the
        /// rise of the worst slack over: the passes end when the last this many passes
        /// together raised it by less than the floor, so at least this many run. 1 reads
        /// each pass alone, which ends the passes at the first pass that moves the worst
        /// slack little, though the next one often moves it more.
        band_gain_passes: i64 = 4, range(1, 1000), measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130, see the design page of the optimisation engine"), experimental, semantic;
        /// Whether the pass `size_band` counts the slew above its bound at the input pins of
        /// the worst paths of the band against a move: a ps of slew above the bound as a ps
        /// of slack. The bound is the target slew of the buffers of the library (each buffer
        /// at ten times its input capacitance), the one the setup search sizes to.
        band_slew: bool = true, any, proposed, experimental, semantic;
        /// Whether `optimize` at the stage `placed` runs the pass `size_joint` as one round
        /// after the last of its phases `setup` and `restructure`: the cells of the critical
        /// zone are sized together by Lagrangian relaxation, many in an iteration, and the
        /// best state the placed timer saw is kept. When the pass changed a cell the band
        /// sizing (with `opt.sizing.band`) and the setup search run once more, and a round
        /// that then ends below its start is taken back. A step that places its cells does not run it (`OPT0296`).
        joint: bool = true, any, measured("ibex.minimal and cv32e40p.default, ASAP7 and sky130: the median achieved period is lower at the three missed points and the met points are the same, see the design page of the optimisation engine"), experimental, semantic;
        /// The most iterations of `size_joint`: a cost cap, not a target. The iterations end
        /// earlier when the best state has not changed for twelve of them.
        joint_passes: i64 = 40, range(1, 1000), proposed, experimental, semantic;
        /// The zone that the pass `size_joint` works on, in percent of the shortest clock
        /// period: the cells on a path to an endpoint at most this far above the worst setup
        /// slack. With 0, or with no clock of a finite period, there is no zone and the pass
        /// sizes no cell.
        joint_zone_pct: f64 = 10.0, range(0.0, 100.0), proposed, experimental, semantic;
        /// The weight of the area in the cost of a member in `size_joint`: the share of the
        /// shortest clock period less the worst slack that the whole area of the cells of the
        /// zone counts as.
        /// 0 sizes for delay alone.
        joint_area_weight: f64 = 0.1, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The exponent of the multiplier update of `size_joint`: the multiplier of a timing
        /// arc is multiplied by one minus its slack above the worst slack over the shortest
        /// clock period less the worst slack, to this power, in the first iteration; the power falls by a fifth
        /// with each iteration, not below 8. A higher value puts the weight on the arcs next
        /// to the worst slack.
        joint_sharpness: f64 = 256.0, range(0.0, 100_000.0), proposed, experimental, semantic;
        /// The share of its slack above the worst setup slack that one resize of `size_joint`
        /// may take from a pin it makes later. With 0 a resize makes no timed pin later; a
        /// pin at the worst slack is never made later.
        joint_margin_share: f64 = 0.1, range(0.0, 1.0), proposed, experimental, semantic;
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobValue, Knobs};

    use super::*;

    #[test]
    fn names_and_defaults() {
        let defs = OptKnobs::defs();
        let names: Vec<_> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "opt.buffers",
                "opt.fanout_gain",
                "opt.max_fanout",
                "opt.critical_slack"
            ]
        );
        let defs = OptBufferKnobs::defs();
        assert_eq!(defs[0].name, "opt.buffer.mode");
        assert_eq!(defs[0].default, KnobValue::Str("threshold".into()));
        assert_eq!(defs.len(), 15);
    }
}
