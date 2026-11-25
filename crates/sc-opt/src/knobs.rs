//! The knobs of the buffering stage.

sc_api::knobs! {
    /// Knobs of the design-rule stage.
    pub struct OptKnobs in "opt" {
        /// The buffers `opt.buffer` may insert, as library cell names. Empty takes every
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

sc_api::knobs! {
    /// Knobs of `opt.buffer`.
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
        /// The most repair rounds.
        rounds: i64 = 4, range(1, 1000), proposed, experimental, semantic;
        /// The percent by which the repair stays below a transition limit, so that it overfixes
        /// (`-slew_margin` of the reference repair command, default 0).
        slew_margin: f64 = 0.0, range(0.0, 99.0), proposed, experimental, semantic;
        /// The percent by which the repair stays below a capacitance limit, so that it overfixes
        /// (`-cap_margin` of the reference repair command, default 0).
        cap_margin: f64 = 0.0, range(0.0, 99.0), proposed, experimental, semantic;
        /// Whether `opt.repair_design` takes out the inserted buffers it does not need. A later
        /// repair of a flow can leave it off: it adds few buffers, and the tries cost the most.
        recover: bool = true, any, proposed, experimental, semantic;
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
    }
}

sc_api::knobs! {
    /// Knobs of `opt.rebuffer` (those of the trees are `opt.buffer`).
    pub struct OptRebufferKnobs in "opt.rebuffer" {
        /// The required time in ps that the area recovery of `opt.rebuffer` does not give back:
        /// the relaxation of the floor is reduced by it (never below 0), so a larger value keeps
        /// more of the slack of the timing tree for what the later steps take.
        margin_ps: f64 = 0.0, range(0.0, 1.0e12), proposed, experimental, semantic;
        /// The root of a tree with more leaves than `opt.buffer.dp_sinks` is planned with its
        /// critical sinks and clusters of the others as terminals. Off, such a root keeps its
        /// tree and only the small subtrees below it are rebuffered.
        isolate: bool = true, any, proposed, experimental, semantic;
        /// The rule that ranks the solutions of the dynamic program: `closed` the driver at the
        /// total load of its wire and the closed-form sink rule, `timer` the rule of the timer
        /// (the effective capacitance and the waveform at each sink). The tree that is kept is
        /// judged by the rule of the timer either way.
        rank: String = "closed", one_of("closed", "timer"), proposed, experimental, semantic;
    }
}

sc_api::knobs! {
    /// Knobs of `opt.repair_timing`.
    pub struct OptRepairTimingKnobs in "opt.repair_timing" {
        /// Endpoints with a setup slack below this value in ps are violating. 0 is no margin
        /// (the reference repair command states no default for its margin).
        setup_margin: f64 = 0.0, range(0.0, 1.0e12), proposed, experimental, semantic;
        /// The most rounds of the hold mode (its `max_rounds` default).
        hold_rounds: i64 = 40, range(1, 100_000), proposed, experimental, semantic;
        /// Whether a pass may move the loads with slack of a driver behind a new buffer (a split);
        /// not in a step with `legalize_changed`.
        split_load: bool = true, any, measured("leave-one-out on ibex.minimal and cvfpu.fp32_fma at their reference periods, see the design page"), experimental, semantic;
        /// Whether a pass may trade the nets of two input pins of the same function of a driver
        /// so that the signal of the path takes the faster pin (also in a step with
        /// `legalize_changed`: a swap moves no cell).
        swap_pins: bool = true, any, measured("on against off on ibex.minimal and cvfpu.fp32_fma at their reference periods, the full arm: a shorter period on both; in the step after detailed placement on ibex.minimal 8000 ps, see the design page"), experimental, semantic;
        /// Whether the driver of a stage may be a sequential cell (the output of a flop on the
        /// path); its clock pin is not part of the stage. Off: on against off it gave a longer period
        /// on ibex.minimal and the same on cvfpu.fp32_fma (see the design page).
        size_sequential: bool = false, any, measured("leave-one-out on ibex.minimal and cvfpu.fp32_fma at their reference periods, see the design page"), experimental, semantic;
        /// The most passes of the setup mode, over both phases (a pass is one commit and its
        /// judgement).
        passes: i64 = 2000, range(1, 1_000_000), measured("ibex.minimal and cvfpu.fp32_fma at their reference periods: 2000 and 4000 give the same result, the loop stops by itself before it; see the design page"), experimental, semantic;
        /// The most passes of the worst-slack phase per stage of the worst path of its first
        /// pass: the total budget of the phase follows the path, not the design.
        stage_budget: i64 = 20, range(1, 100_000), measured("ibex.minimal and cvfpu.fp32_fma at their reference periods: 20 gives a shorter period than 10 on both and no more area; 40 gives the same as 20 on cvfpu.fp32_fma; see the design page"), experimental, semantic;
        /// An endpoint of the worst-slack phase is given up after this many passes in a row
        /// that do not improve it; the best state of the endpoint is put back. The limit
        /// `decreasing_slack_max_passes_` of the setup policy of the reference resizer.
        endpoint_patience: i64 = 50, range(1, 100_000), literature("openroad-rsz-setup-code"), experimental, semantic;
        /// The total phase stops after this many kept batches in a row without a gain in the
        /// total. Our own phase (the reference has none); the value is the endpoint limit.
        total_patience: i64 = 50, range(1, 100_000), measured("ibex.minimal and cvfpu.fp32_fma at their reference periods: 5, 50 and 200 give the same result; see the design page"), experimental, semantic;
        /// How far in ps an endpoint may end below its floor in the do-no-harm guards of both
        /// modes: the floor of a setup or hold endpoint is the lower of its slack at the start of
        /// the command and zero. A new buffer or a resize shifts the load on the other sinks of a
        /// net, and the endpoints behind them, by 0.00002 to 5 ps (measured on `ibex.minimal`
        /// and `ibex.full`); with 0 every such shift undoes the round. The default is a decision
        /// of the owner, not a published value. A negative value is `OPT0070`.
        ripple_ps: f64 = 0.5, range(-1.0e12, 1.0e12), proposed, experimental, semantic;
        /// With `legalize_changed`, a resized cell that the placement moves farther than this
        /// many um (rectilinear) does not stay: in the setup mode its pass is undone, in the hold
        /// mode it gets its original cell back at its original place. 0 is off: no resize is
        /// taken back.
        max_move_um: f64 = 0.0, range(0.0, 1.0e9), measured("ibex.minimal sky130: taking a resize back loses more timing than the move, see the design page"), experimental, semantic;
    }
}

sc_api::knobs! {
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
    }
}

#[cfg(test)]
mod tests {
    use sc_api::knob::{KnobValue, Knobs};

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
        assert_eq!(defs.len(), 13);
    }
}
