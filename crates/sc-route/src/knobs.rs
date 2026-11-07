//! The knobs of the routing estimate.

sc_api::knobs! {
    /// Knobs of `route.estimate`.
    pub struct RouteEstimateKnobs in "route.estimate" {
        /// Whether the rip-up pass tries Z shapes (one extra bend inside the box of a tree
        /// edge, FastRoute's pattern set) as well as L shapes. The first pass routes L shapes
        /// only. Proposed: the design page compares both.
        z: bool = true, any, proposed, experimental, semantic;
        /// The cost of one via level, as the length of wire in um that costs the same at an
        /// empty GCell. Proposed: our own value, chosen on the serial_link comparison of the
        /// design page.
        via_um: f64 = 3.0, range(0.0, 10000.0), proposed, experimental, semantic;
        /// The weight `w` of the congestion term: one DBU of wire costs `1 + w / (1 +
        /// exp(s * f))` in a GCell with `f` free tracks left on the layer, the logistic form
        /// of CUGR's resource cost. Proposed: our own value, see the design page.
        congestion_weight: f64 = 4.0, range(0.0, 1000.0), proposed, experimental, semantic;
        /// The slope `s` of the congestion term, per free track. Proposed: our own value,
        /// see the design page.
        slope: f64 = 1.0, range(0.0, 64.0), proposed, experimental, semantic;
        /// Merges every `coarsen` columns and rows of GCells into one before routing, so the
        /// estimate runs on a coarser grid of the same design. 1 routes on the grid as given.
        /// Proposed: the coarsening experiment sets it.
        coarsen: i64 = 1, range(1, 64), proposed, experimental, semantic;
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
