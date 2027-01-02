//! The knobs of the routing estimate.

craft_api::knobs! {
    /// Knobs of `route.estimate`.
    pub struct RouteEstimateKnobs in "route.estimate" {
        /// Whether the rip-up pass tries Z shapes (one extra bend inside the box of a tree
        /// edge, FastRoute's pattern set) as well as L shapes. The first pass routes L shapes
        /// only. Proposed: the design page compares both.
        z: bool = true, any, proposed, experimental, semantic;
        /// Which nets the rip-up pass routes: `two-pass` reroutes the nets on an overflowed edge
        /// of the first pass against the first-pass demand of the others; `live` routes every
        /// net, smallest box first, against the demand of the nets routed before it alone, the
        /// order of the pattern stage of InstantGR (Xiao and others, TCAD 2026). Proposed: the
        /// design page compares both.
        schedule: String = "two-pass", one_of("two-pass", "live"), proposed, experimental, semantic;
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
        /// the overflow is counted against what is planned with. 1 with `reserve_min` 1 turns the
        /// reserve off.
        /// The layer the pin accesses land on takes no reserve: its pins are static demand.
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
        /// estimate except the one the pin accesses land on (static demand instead). A name that is not one of them is `RTE0035`. Proposed: a kit chooses
        /// its hot layers from its own measurement.
        reserve_layers: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of `route.global`: rip-up and reroute by maze under negotiated congestion.
    pub struct RouteGlobalKnobs in "route.global" {
        /// The engine of rip-up and reroute: `maze` reroutes whole nets by 3D maze under negotiated
        /// congestion; `nthu` negotiates on a 2D plane with the capacity summed per direction over
        /// the layers, one two-pin segment at a time, as NTHU-Route 3.0 does, then assigns layers;
        /// `instantgr` routes every net once as L shapes on a GPU, in batches of nets that share no
        /// GCell, with the cost of the ISPD 2024 contest, the pattern stage of InstantGR (Xiao and
        /// others, TCAD 2026). It needs a GPU and a build with the kernels (`RTE0053` without).
        /// Temporary: `maze` stays the default until `nthu` passes the ISPD 2008 gate on the
        /// designs the reference routes clean (milestone gate of the global routing plan); if it
        /// does not by 2027-02-01 the knob and the engine that loses are removed, and with the `nthu`
        /// engine the knobs `nthu_*` go.
        engine: String = "maze", one_of("maze", "nthu", "instantgr"), proposed, experimental, semantic;
        /// The weight of the overflow cost of the `instantgr` engine, in GCell sides of wire:
        /// an edge at its capacity costs this much, and the cost grows by the exponential of
        /// half the tracks over the capacity. 1 is the ratio of the ISPD 2024 contest.
        instantgr_overflow: f64 = 1.0, range(0.0, 1.0e6), literature("ispd24gr"), experimental, semantic;
        /// Whether the `instantgr` engine runs its second stage: the nets whose wires cross
        /// more than 12 full edges are routed again over a detour graph (Z shapes, and
        /// congested runs of a tree moved to other rows or columns).
        instantgr_detours: bool = true, any, literature("instantgr26"), experimental, semantic;
        /// The GPU the `instantgr` engine runs on, counted from 0.
        instantgr_device: i64 = 0, range(0, 1024), proposed, experimental, non_semantic;
        /// The most iterations of the main stage of the `nthu` engine. The published source of
        /// NTHU-Route 3.0 runs 150.
        nthu_iterations: i64 = 150, range(0, 1000), literature("nthuroute3"), experimental, semantic;
        /// The overflow of the `nthu` plane in tracks at or below which its main stage ends and
        /// the refinement stage begins. The published source ends its main stage at a threshold
        /// of total overflow chosen per design. Proposed: our own value, see the global routing
        /// page.
        nthu_switch: f64 = 4.0, range(0.0, 1.0e9), proposed, experimental, semantic;
        /// The share of its value by which the least overflow of the `nthu` plane must fall over
        /// the last half of the iterations of the main stage for the stage to go on, 0 for none.
        /// The published source and paper have no such rule. Proposed: our own value, see the
        /// global routing page.
        nthu_plateau: f64 = 0.2, range(0.0, 1.0), proposed, experimental, semantic;
        /// The box margin of the first iteration of the `nthu` engine, in GCells around the box
        /// of a segment; it grows by 1 per iteration. The paper gives 10 (TCAD 2010, p. 1935);
        /// the published source takes a base per design. Proposed: our own value, see the global
        /// routing page.
        nthu_box: i64 = 12, range(0, 65535), proposed, experimental, semantic;
        /// The most iterations of the refinement stage of the `nthu` engine. The published
        /// source of NTHU-Route 3.0 takes 20 in its benchmark script for all but two designs.
        nthu_refine_iterations: i64 = 20, range(0, 1000), literature("nthuroute3"), experimental, semantic;
        /// The box margin of the first iteration of the refinement stage of the `nthu` engine,
        /// in GCells around the box of a segment: 10 in the published source.
        nthu_refine_box: i64 = 10, range(0, 65535), literature("nthuroute3"), experimental, semantic;
        /// The iterations of the refinement stage of the `nthu` engine without a lower overflow
        /// after which it ends, 0 for none. The published source runs its iterations to the
        /// bound. Proposed: our own value, see the global routing page.
        nthu_refine_patience: i64 = 9, range(0, 1000), proposed, experimental, semantic;
        /// The growth of the box margin per iteration of the refinement stage of the `nthu`
        /// engine, in GCells: 15 in the published source.
        nthu_refine_expand: i64 = 15, range(0, 65535), literature("nthuroute3"), experimental, semantic;
        /// The most iterations of the main stage of rip-up and reroute. NTHU-Route 2.0 gives no
        /// count (TCAD 2010, p. 1934: "a pre-defined number of iterations"). Proposed: our own value, see the
        /// global routing page.
        iterations: i64 = 50, range(0, 1000), proposed, experimental, semantic;
        /// The share of the edge and layer pairs with overflow at or below which the main stage
        /// ends and the refinement stage begins. NTHU-Route 2.0 ends its main stage at a
        /// threshold of total overflow or at an iteration bound and gives neither value (TCAD
        /// 2010, p. 1934); a share keeps the threshold the same measure on every grid. Proposed:
        /// our own value, see the global routing page.
        main_overflow_share: f64 = 0.0002, range(0.0, 1.0), proposed, experimental, semantic;
        /// Rip up and reroute only the connections of a net that cross an overflowed edge and
        /// layer, and keep the rest of its route, as NTHU-Route 2.0 does with the two-pin nets
        /// of a Steiner tree (TCAD 2010, p. 1934); off rips up the whole net. A net on its
        /// first maze route, and every net of the refinement stage, is ripped up whole. Off by
        /// default: a kept connection keeps its first pattern route, which can leave a long
        /// trunk on a low layer through a dense pocket, and the detailed route of ibex.minimal
        /// then does not close in 64 rows (global routing page).
        rip_connections: bool = false, any, measured("ibex.minimal sky130, global routing page"), experimental, semantic;
        /// The window of the stall rule of the main stage, in iterations: the stage ends when
        /// the least overflow seen fell by less than `route.global.stall_share` over the last
        /// window. 0 switches the rule off. NTHU-Route 2.0 has no such rule (TCAD 2010, p.
        /// 1934). Proposed: our own value, see the global routing page.
        stall_window: i64 = 4, range(0, 1000), proposed, experimental, semantic;
        /// The share of the least overflow at the start of the window by which it must fall
        /// over `route.global.stall_window` iterations for the main stage to go on. Proposed:
        /// our own value, see the global routing page.
        stall_share: f64 = 0.03, range(0.0, 1.0), proposed, experimental, semantic;
        /// The iterations of the refinement stage without a better state after which it ends,
        /// 0 for none. The paper has no such rule. Proposed: our own value, see the global
        /// routing page.
        refine_patience: i64 = 2, range(0, 1000), proposed, experimental, semantic;
        /// The most iterations of the refinement stage, where every net on an overflowed edge is
        /// ripped up and rerouted at a cost of 1 per overflowed edge and 0 otherwise (TCAD 2010,
        /// p. 1934). The paper's order, the most overflowed edges crossed first, holds only inside a
        /// region of the maze schedule; the schedule orders regions, phases and squares first (an
        /// order of ours). The stage ends earlier when no overflow is left. The paper gives no count. Proposed: our own value,
        /// see the global routing page.
        refine_iterations: i64 = 10, range(0, 1000), proposed, experimental, semantic;
        /// The growth of the margin of a box per iteration of the refinement stage, in GCells:
        /// 10 in NTHU-Route (TCAD 2010, p. 1935), against 1 in its main stage.
        refine_margin_growth: i64 = 10, range(0, 1000), literature("nthuroute2-10"), experimental, semantic;
        /// The margin of the box of a maze route around the pins of its net, in GCells.
        /// Proposed: our own value.
        margin: i64 = 2, range(0, 1000), proposed, experimental, semantic;
        /// The growth of that margin per earlier maze route of the net, in GCells.
        /// NTHU-Route, which NTHU-Route 2.0 builds on, grows its box by 1 per iteration from 10
        /// (TCAD 2010, p. 1935); NTHU-Route 2.0 states no value. Proposed: our own value, see
        /// the global routing page.
        margin_growth: i64 = 4, range(0, 1000), proposed, experimental, semantic;
        /// The largest margin, in GCells: the growth stops there, so a net that keeps its
        /// overflow does not search ever larger boxes. Proposed: our own value, see the global
        /// routing page.
        margin_max: i64 = 40, range(0, 1000), proposed, experimental, semantic;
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
    }
}

craft_api::knobs! {
    /// Knobs of the maze search of `route.global`.
    pub struct RouteMazeKnobs in "route.maze" {
        /// The most nodes (GCells times layers) of the box of one maze search. A net whose
        /// pins alone span more keeps its route (note `RTE0010`). It bounds the search memory
        /// per task at 24 bytes per node. Proposed: our own value.
        max_nodes: i64 = 4_000_000, range(1000, 1_000_000_000), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of `route.pin_access`.
    pub struct RoutePinAccessKnobs in "route.pin_access" {
        /// The access points a pin needs before the search for points of lower classes stops.
        points: i64 = 3, range(1, 64), literature("Kahng, Wang and Xu, DAC 2020, p. 3: k = 3"), experimental, semantic;
        /// The points a pin gets in all: the search goes on past `points` through the coordinate
        /// classes of higher cost (half-track, shape centre, enclosure boundary on either axis)
        /// until a pin has this many, so the router can end where the published kinds allow. The
        /// larger of `points` and `candidates` is the target; a value of 3 or less is the
        /// published search alone. Every stored point is a line of the graph of a clip, so
        /// the nodes of a clip grow with the square of the points.
        candidates: i64 = 3, range(1, 64), proposed, experimental, semantic;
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

craft_api::knobs! {
    /// Knobs of `route.detailed`. The prices are in cost units of one smallest track pitch of
    /// wire. Proposed: our own values, on the detailed routing page.
    pub struct RouteDetailedKnobs in "route.detailed" {
        /// The extra cost of wire outside the guide, as a factor of its length (Dr. CU, section
        /// IV-A, "out-of-guide penalty"). Proposed: our own value.
        outside_guide: i64 = 1, range(0, 1000), proposed, experimental, semantic;
        /// Switches wrong-way wire on a one-direction layer on (any value above 0) or off (0):
        /// the steps against the direction and the stubs from an off-track point to a track on a
        /// layer with steps. The price of a step is set by the table of the repair; off, the
        /// stubs from off-track points stay, at their length plus a fixed price, as on a layer
        /// without steps. Our own value, measured.
        wrong_way_factor: i64 = 12, range(0, 1000), proposed, experimental, semantic;
        /// Give each pin all the access points the analysis stored, and let the route choose the
        /// point and with it the via; off keeps the one point per pin that the analysis chose.
        /// The preferred point's via of every pin stays reserved against other nets until the net is routed.
        /// A point off the routing graph is offered only to a pin whose chosen point is off it
        /// too. The published form is several points per pin with the choice left to the search
        /// (TritonRoute, TCAD 2021, p. 9); the default is measured.
        access_points: bool = true, any, measured("ibex.minimal and ibex.full sky130, ibex.minimal ASAP7, docs/design/routing/detailed-routing"), experimental, semantic;
        /// The price of ending a pin at a point the analysis did not choose, in track pitches.
        /// The published form has no price per point (TritonRoute, TCAD 2021, p. 9, Eq. 2).
        access_cost: i64 = 0, range(0, 1000), literature("Kahng, Wang and Xu, TCAD 2021, p. 9, Eq. 2: no cost per access point"), experimental, semantic;
        /// Let the repair choose the access point of a pin again when it rips a net in a clip:
        /// the pin's set is offered to the search of each ripped net for its terminals inside the
        /// clip, and the access via of the point is metal of the net, ripped and added with
        /// it. Needs `access_points`; off keeps the point of row 0 fixed.
        repair_access: bool = true, any, measured("ibex.minimal sky130 and ASAP7, docs/design/routing/detailed-routing"), experimental, semantic;
        /// The last row of the table of the repair that runs (rows 0 to 64, one per iteration;
        /// row 0 makes the first routes); 0 runs row 0 only. The repair stops
        /// earlier on a clean state. The level `run.effort` sets the last row unless this knob was
        /// given a value.
        iterations: i64 = 64, range(0, 64), literature("openroad-drt-dr"), experimental, semantic;
        /// Save the state the repair carries from row to row (the routed metal, the points of
        /// the pins, the best state, the flow state and the growth of the clips) to the file
        /// `rows_out` after each finished row, so a run can go on at a later row
        /// (`start_row`). Only the latest row is kept, so the file does not grow with the rows.
        /// Off by default; it changes no result.
        save_rows: bool = false, any, proposed, experimental, non_semantic;
        /// The row at which the repair starts, from the state in the file `rows_in` that
        /// `save_rows` wrote after the row before it. The earlier rows do not run again, and the rows from here on give the routes and the counts of the run that
        /// saved the file, at any thread count. 0 runs from row 0.
        start_row: i64 = 0, range(0, 64), proposed, experimental, semantic;
        /// The stall rule of the repair: after the last row of a block of rows (the rows from
        /// one row that rips up every net to the row before the next), the repair stops when
        /// the least count of violations so far is at least this value and fell by less than
        /// `route.detailed.stall_share` of the least count at the end of the block before.
        /// 0 switches the rule off. The detailed router of the reference flow has no such
        /// rule. Proposed: our own value, see the detailed routing page.
        stall_violations: i64 = 1000, range(0, 1_000_000_000), proposed, experimental, semantic;
        /// The share of the least count at the end of the block before by which the least
        /// count must fall over a block for the repair to go on (`route.detailed.stall_violations`).
        /// Proposed: our own value, see the detailed routing page.
        stall_share: f64 = 0.05, range(0.0, 1.0), proposed, experimental, semantic;
    }
}
