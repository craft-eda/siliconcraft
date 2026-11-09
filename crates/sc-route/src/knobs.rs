//! The knobs of the routing estimate.

sc_api::knobs! {
    /// Knobs of `route.estimate`.
    pub struct RouteEstimateKnobs in "route.estimate" {
        /// Whether the rip-up pass tries Z shapes (one extra bend inside the box of a tree
        /// edge, FastRoute's pattern set) as well as L shapes. The first pass routes L shapes
        /// only. Proposed: the design page compares both.
        z: bool = true, any, proposed, experimental, semantic;
        /// The cost of one via level, as the length of wire that costs the same at an empty
        /// GCell, in GCell sides, so it scales with the grid of the kit. Proposed: our own value,
        /// see the global routing page.
        via_gcells: f64 = 0.435, range(0.0, 10000.0), proposed, experimental, semantic;
        /// The weight `w` of the congestion term: one DBU of wire costs `1 + w / (1 +
        /// exp(s * f))` in a GCell with `f` free tracks left on the layer, the logistic form
        /// of CUGR's resource cost. Proposed: our own value, see the design page.
        congestion_weight: f64 = 4.0, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The slope `s` of the congestion term, per free track. Proposed: our own value,
        /// see the design page.
        slope: f64 = 1.0, range(0.0, 64.0), proposed, experimental, semantic;
        /// The weight of the resistance of a layer in the cost of its wire: one DBU of wire on a
        /// layer costs `w * R / Rmax` more, with `R` the resistance per length of the layer and
        /// `Rmax` the largest of the routing layers. It sends long wires to the upper layers,
        /// where a via stack pays for itself. 0 turns it off. A routing layer without a resistance
        /// turns it off too, with the note `RTE0033`. Proposed: our own value, see the global
        /// routing page.
        layer_r_weight: f64 = 0.8, range(0.0, 1000.0), proposed, experimental, semantic;
        /// Merges every `coarsen` columns and rows of GCells into one before routing, so the
        /// estimate runs on a coarser grid of the same design. 1 routes on the grid as given.
        /// Proposed: the coarsening experiment sets it.
        coarsen: i64 = 1, range(1, 64), proposed, experimental, semantic;
        /// The share of the free tracks of a GCell that the router plans with where pins and
        /// local wiring use nothing (the soft capacity of SPRoute 2.0: about 90 % of the hard
        /// capacity at low congestion). The rest is left for pin access and local wires, and
        /// the overflow is counted against what is planned with. 1 with `reserve_min` 1 turns the reserve off.
        reserve_max: f64 = 0.9, range(0.0, 1.0), literature("sproute2-22"), experimental, semantic;
        /// The share left under the heaviest local use (the bottom line of the logistic ratio
        /// of the soft capacity). The default equals `reserve_max`, so every GCell keeps the same
        /// share and the pins and wires do not shape it; a kit sets a lower value from its own
        /// measurement. Proposed: see the global routing page.
        reserve_min: f64 = 0.9, range(0.0, 1.0), proposed, experimental, semantic;
        /// The local congestion (pins per routing site plus `reserve_rudy_weight` times wire per
        /// free track length) at which the share is halfway between `reserve_max` and
        /// `reserve_min`. Proposed: our own value, see the global routing page.
        reserve_mid: f64 = 0.5, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The slope of the logistic ratio, per unit of local congestion. Proposed: our own
        /// value, see the global routing page.
        reserve_slope: f64 = 4.0, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The weight of the wire (RUDY) term of the local congestion against the pin term.
        /// Proposed: our own value, see the global routing page.
        reserve_rudy_weight: f64 = 1.0, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The routing layers the reserve applies to, by name. Empty: all layers of the
        /// estimate. A name that is not one of them is `RTE0035`. Proposed: a kit chooses
        /// its hot layers from its own measurement.
        reserve_layers: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
    }
}

sc_api::knobs! {
    /// Knobs of `route.global`: rip-up and reroute by maze under negotiated congestion.
    pub struct RouteGlobalKnobs in "route.global" {
        /// The most rip-up and reroute iterations. Proposed: our own value, see the global
        /// routing page.
        iterations: i64 = 30, range(0, 1000), proposed, experimental, semantic;
        /// The iterations in a row without a better state (less overflow, then less wire and
        /// vias) after which rip-up and reroute stops. Proposed: our own value.
        patience: i64 = 5, range(1, 1000), proposed, experimental, semantic;
        /// The fraction of the least overflow that must fall within `patience` iterations, or
        /// rip-up and reroute stops and keeps the best state; 0 turns the rule off. Proposed:
        /// our own value, see the global routing page.
        stall_fraction: f64 = 0.03, range(0.0, 1.0), proposed, experimental, semantic;
        /// The margin of the box of a maze route around the pins of its net, in GCells.
        /// Proposed: our own value.
        margin: i64 = 2, range(0, 1000), proposed, experimental, semantic;
        /// The growth of that margin per earlier maze route of the net, in GCells. Proposed:
        /// our own value.
        margin_growth: i64 = 2, range(0, 1000), proposed, experimental, semantic;
        /// The largest margin, in GCells: the growth stops there, so a net that keeps its
        /// overflow does not search ever larger boxes. Proposed: our own value.
        margin_max: i64 = 10, range(0, 1000), proposed, experimental, semantic;
        /// How many GCells a single search of a multi-pin net may go beyond the box of its start
        /// nodes and its aim, on top of the margin of the net. Proposed: our own value, see the
        /// global routing page.
        search_margin: i64 = 16, range(0, 65535), proposed, experimental, semantic;
        /// The region side of the lowest level of the maze schedule, in GCells, at least 2: nets
        /// run in parallel in disjoint squares of this side, and the side doubles per level.
        /// Proposed: our own value, see the global routing page.
        region: i64 = 32, range(2, 65536), proposed, experimental, semantic;
        /// The largest box side routed in regions, in GCells; a larger net runs in bulk batches
        /// on frozen demand. Proposed: our own value, see the global routing page.
        bulk_side: i64 = 16, range(0, 65536), proposed, experimental, semantic;
        /// The most nets of a bulk batch. Proposed: our own value, see the global routing page.
        bulk_nets: i64 = 16, range(1, 65536), proposed, experimental, semantic;
        /// The present congestion factor of the first iteration: one DBU of wire in a GCell
        /// that one more track would overuse by `o` tracks costs `1 + present * o` times its
        /// base and history cost (the present term of PathFinder). Proposed: our own value.
        present_start: f64 = 0.5, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The factor the present congestion factor grows by per iteration. Proposed: our
        /// own value.
        present_growth: f64 = 1.5, range(1.0, 100.0), proposed, experimental, semantic;
        /// The growth of the history cost of a GCell per track of its overflow after each
        /// iteration, in units of the cost of wire in an empty GCell (the history term of
        /// PathFinder). Proposed: our own value.
        history_step: f64 = 1.0, range(0.0, 1000.0), proposed, experimental, semantic;
    }
}

sc_api::knobs! {
    /// Knobs of the maze search of `route.global`.
    pub struct RouteMazeKnobs in "route.maze" {
        /// The most nodes (GCells times layers) of the box of one maze search. A net whose
        /// pins alone span more keeps its route (note `RTE0010`). It bounds the search memory
        /// per task at 24 bytes per node. Proposed: our own value.
        max_nodes: i64 = 4_000_000, range(1000, 1_000_000_000), proposed, experimental, semantic;
    }
}

sc_api::knobs! {
    /// Knobs of `route.pin_access`.
    pub struct RoutePinAccessKnobs in "route.pin_access" {
        /// The access points a pin needs before the search for points of lower classes stops.
        points: i64 = 3, range(1, 64), literature("Kahng, Wang and Xu, DAC 2020, p. 3: k = 3"), experimental, semantic;
        /// The access patterns per unique instance.
        patterns: i64 = 3, range(1, 16), literature("Kahng, Wang and Xu, DAC 2020, p. 5, footnote 2: up to three"), experimental, semantic;
        /// The weight of y in the pin order `x + alpha * y` of the access pattern program.
        alpha: f64 = 0.3, range(0.0, 1.0), literature("Kahng, Wang and Xu, DAC 2020, p. 3: 0.3"), experimental, semantic;
        /// How the points of neighbouring cells are chosen: `dp`, the program over patterns
        /// along a cluster; `sat`, incremental SAT over the points of each pin. Proposed: the
        /// detailed routing page has the comparison.
        selection: String = "sat", one_of("dp", "sat"), proposed, experimental, semantic;
    }
}

sc_api::knobs! {
    /// Knobs of `route.detailed`. The prices are in cost units of one smallest track pitch of
    /// wire. Proposed: our own values, on the detailed routing page.
    pub struct RouteDetailedKnobs in "route.detailed" {
        /// The cost a window may hold before it splits: guide cells of nets plus 4 per terminal
        /// plus one per fixed polygon. Windows are many and small so that work stealing evens out
        /// the tail; the result depends on it, the thread count does not. Proposed: our own value.
        window_cost: i64 = 20000, range(1, 1_000_000_000), proposed, experimental, semantic;
        /// The least side of a window in GCells, so that a search keeps room around a dense spot.
        /// Proposed: our own value.
        window_min: i64 = 8, range(1, 1000), proposed, experimental, semantic;
        /// The GCells a search may go beyond the box of its piece, inside the window. Proposed:
        /// our own value.
        margin: i64 = 1, range(0, 1000), proposed, experimental, semantic;
        /// The price of a via. Proposed: our own value.
        via_cost: i64 = 32, range(0, 100_000), proposed, experimental, semantic;
        /// The price of a wire step or via that would short another owner (Dr. CU, section IV-A,
        /// "short/spacing violation penalty"). Proposed: our own value.
        short_cost: i64 = 64, range(0, 100_000), proposed, experimental, semantic;
        /// The price of a wire step or via within spacing of another owner. Proposed: our own
        /// value.
        spacing_cost: i64 = 16, range(0, 100_000), proposed, experimental, semantic;
        /// The price of a via whose pad would lie closer to metal of its own net than the
        /// spacing of the layer asks of one owner without joining it (the vias at the two ends
        /// of a short run, and a pad beside the net's earlier shapes), per layer in violation.
        /// A rule check counts such a gap as a spacing violation although the shapes share a
        /// net. The price is the conflict cost of Dr. CU (section IV-A) applied to the net's own
        /// shapes. Proposed: our own value.
        gap_cost: i64 = 128, range(0, 100_000), proposed, experimental, semantic;
        /// The extra cost of wire outside the guide, as a factor of its length (Dr. CU, section
        /// IV-A, "out-of-guide penalty"). Proposed: our own value.
        outside_guide: i64 = 1, range(0, 1000), proposed, experimental, semantic;
        /// The price of a segment that cannot meet the minimum area (Dr. CU, section IV-B,
        /// `w_minArea`). Proposed: our own value.
        min_area_cost: i64 = 8, range(0, 100_000), proposed, experimental, semantic;
        /// The price of the wrong-way stub from an off-track point to a track. Proposed: our own
        /// value.
        wrong_way: i64 = 2, range(0, 100_000), proposed, experimental, semantic;
        /// Price wire steps and via pads in the regions beyond the line ends and corners of
        /// another owner's metal (end-of-line, end-of-line keep-out and corner spacing rules) as
        /// spacing conflicts, and pads whose own ends face it. Proposed: our own choice.
        line_ends: bool = true, any, proposed, experimental, semantic;
        /// Also price the vias at the two ends of a short run inside one path (`gap_cost`), not
        /// only a via beside the earlier shapes of its net. It keeps three search states on a
        /// node where a layer has one and costs search time. Proposed: our own choice.
        gap_hops: bool = false, any, proposed, experimental, semantic;
        /// The most iterations of the repair after the first pass; 0 runs the first pass only.
        /// Proposed: our own value.
        iterations: i64 = 16, range(0, 10_000), proposed, experimental, semantic;
        /// The iterations without fewer violations than the best state before the repair stops,
        /// also the span of the stall test. Proposed: our own value.
        patience: i64 = 3, range(1, 10_000), proposed, experimental, semantic;
        /// The repair stops when the fewest violations fell by less than this share of
        /// themselves over the last `patience` iterations. Proposed: our own value.
        stall_fraction: f64 = 0.05, range(0.0, 1.0), proposed, experimental, semantic;
        /// The side of a repair window in GCells.
        repair_window: i64 = 7, range(1, 1000), literature("Kahng, Wang and Xu, IEEE TCAD 2021: clips of 7 by 7 GCells"), experimental, semantic;
        /// The GCells a repair search may go beyond the box of its terminals, inside its window,
        /// plus the level of the window. Proposed: our own value.
        repair_margin: i64 = 1, range(0, 1000), proposed, experimental, semantic;
        /// The most times a net of a repair window is ripped up and routed again. The published value
        /// is used in every iteration; the published first iteration uses 1.
        inner: i64 = 4, range(1, 1000), literature("tritonroute21, p. 9: maxIter 4 per net from the second outer iteration"), experimental, semantic;
        /// The most times a piece of a first-pass window is ripped up and routed again after the
        /// window's check (the limit of the loop, apart from `inner`); 0 leaves the first pass
        /// without a check. The published first iteration uses 1; the default is 0 because the
        /// loop costs several times the first pass (see the design page).
        first_inner: i64 = 0, range(0, 1000), proposed, experimental, semantic;
        /// The iterations a violation stays before its window grows by half a side and rips the
        /// nets next to the violation too. Proposed: our own value.
        stuck: i64 = 3, range(1, 10_000), proposed, experimental, semantic;
        /// The start price of a short over its place, in pitches. Proposed: our own value.
        marker_short: i64 = 32, range(0, 100_000), proposed, experimental, semantic;
        /// The start price of a spacing violation over its place. Proposed: our own value.
        marker_spacing: i64 = 16, range(0, 100_000), proposed, experimental, semantic;
        /// The start price of a line-end or corner violation over its place. Proposed: our own
        /// value.
        marker_end: i64 = 16, range(0, 100_000), proposed, experimental, semantic;
        /// The start price of a violation of one shape (area, step, width, enclosure) over its
        /// place. Proposed: our own value.
        marker_shape: i64 = 8, range(0, 100_000), proposed, experimental, semantic;
        /// The factor per iteration of the short prices: the marker and `short_cost`. Proposed:
        /// our own value.
        growth_short: f64 = 1.25, range(1.0, 16.0), proposed, experimental, semantic;
        /// The factor per iteration of the spacing prices: the marker and `spacing_cost`.
        /// Proposed: our own value.
        growth_spacing: f64 = 1.25, range(1.0, 16.0), proposed, experimental, semantic;
        /// The factor per iteration of the line-end and corner marker price. Proposed: our own
        /// value.
        growth_end: f64 = 1.25, range(1.0, 16.0), proposed, experimental, semantic;
        /// The factor per iteration of the one-shape marker price. Proposed: our own value.
        growth_shape: f64 = 1.25, range(1.0, 16.0), proposed, experimental, semantic;
        /// The history a violation adds to its place every iteration it is there, in pitches
        /// (the history term of PathFinder; it never decays). Proposed: our own value.
        history_step: i64 = 8, range(0, 100_000), proposed, experimental, semantic;
    }
}
