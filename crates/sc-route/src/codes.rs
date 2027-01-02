//! The diagnostic codes of this crate. Range: `RTE0001` to `RTE0008` the routing estimate
//! (`RTE0006` is retired and never reused), `RTE0009` to `RTE0011` rip-up and reroute,
//! `RTE0012` to `RTE0018` pin access (`RTE0019` is retired and never reused), `RTE0020` to
//! `RTE0025` detailed routing, `RTE0026` to `RTE0032` reading route guides, `RTE0033` the cost of a layer, `RTE0034` to `RTE0036` the capacity reserve, `RTE0038` wrong-way wiring, `RTE0037` and `RTE0039` are retired and never reused, `RTE0040` a clip too large, `RTE0041` the stop of the repair, `RTE0042` the layers of the row detail, `RTE0043` saved rows of the repair, `RTE0045` and `RTE0046` the wire and demand against the usable capacity, `RTE0047` to `RTE0049` the congestion estimator providers, `RTE0050` the reserve asked for on the layer of the pin accesses, `RTE0051` a repair stopped by a cancel, `RTE0052` a guide that does not join the pins of its net, `RTE0055` to `RTE0059`, `RTE0079` and `RTE0080` the antenna repair, `RTE0081` to `RTE0083` the setup repair on the routed design, `RTE0084` supply nets left to the power grid, `RTE0085` a repair stopped by its stall rule, `RTE0060` to `RTE0062` ECO routing, `RTE0063` to `RTE0073` the antenna diodes, `RTE0089` a port of a pin that must be joined without access. `RTE0030` is retired and never reused.

use craft_api::diag::{Code, CodeInfo};

/// The `GCell` grid has more columns or rows than a [`crate::GIdx`] holds.
pub const GRID_TOO_LARGE: Code = Code::error("RTE0001");
/// The routing layers lack a horizontal or a vertical layer.
pub const NO_LAYER_PAIR: Code = Code::error("RTE0002");
/// More routing layers than the layer assignment takes.
pub const TOO_MANY_LAYERS: Code = Code::error("RTE0003");
/// A pin of a net lies outside the grid.
pub const PIN_OUTSIDE_GRID: Code = Code::error("RTE0004");
/// The wire demand of a `GCell` on a layer is beyond its 32-bit range.
pub const DEMAND_RANGE: Code = Code::error("RTE0005");
/// The pins of the estimate are taken on one layer of the library.
pub const PIN_LAYER: Code = Code::note("RTE0007");
/// A reroute names a net the router does not have.
pub const NET_COUNT: Code = Code::error("RTE0008");
/// Rip-up and reroute stopped with overflow left.
pub const OVERFLOW_LEFT: Code = Code::warning("RTE0009");
/// Nets whose pins span more nodes than one maze search takes kept their route.
pub const MAZE_TOO_LARGE: Code = Code::note("RTE0010");
/// The negotiation schedule of rip-up and reroute.
pub const SCHEDULE: Code = Code::note("RTE0011");

/// A pin with a net has no access point.
pub const NO_ACCESS: Code = Code::error("RTE0012");
/// A pin without a net has no access point.
pub const NO_ACCESS_UNCONNECTED: Code = Code::note("RTE0013");
/// Two chosen access points break a rule together.
pub const ACCESS_CONFLICT: Code = Code::warning("RTE0014");
/// An access data file cannot be read or written.
pub const ACCESS_FILE: Code = Code::error("RTE0015");
/// A chosen access point is blocked by a fixed shape while the pin has another one.
pub const ACCESS_BLOCKED: Code = Code::warning("RTE0016");
/// A master has no access pattern without a violation.
pub const NO_CLEAN_PATTERN: Code = Code::warning("RTE0017");
/// Master pins with off-track access points only.
pub const OFF_TRACK_ONLY: Code = Code::note("RTE0018");

/// A pair of neighbouring routing layers has no via.
pub const NO_LAYER_VIA: Code = Code::error("RTE0020");
/// Two neighbouring routing layers run in one direction.
pub const NOT_ALTERNATING: Code = Code::error("RTE0021");
/// The detailed router has no global route to read.
pub const NO_GUIDES: Code = Code::error("RTE0022");
/// A port of a pin that must be joined has no access.
pub const PORT_NO_ACCESS: Code = Code::warning("RTE0089");
/// Nets are not connected after detailed routing.
pub const OPEN_NETS: Code = Code::warning("RTE0023");
/// A routing layer has no tracks in the design.
pub const NO_TRACKS: Code = Code::error("RTE0024");
/// The design already has regular wiring.
pub const WIRED_ALREADY: Code = Code::error("RTE0025");
/// A route guide names a net the design does not have.
pub const GUIDE_NET_UNKNOWN: Code = Code::error("RTE0026");
/// A route guide names a layer that is not a routing layer of the range.
pub const GUIDE_LAYER_UNKNOWN: Code = Code::error("RTE0027");
/// A route guide rectangle lies outside the die.
pub const GUIDE_OUTSIDE_DIE: Code = Code::error("RTE0028");
/// Nets with two or more connections have no route guide.
pub const GUIDE_NET_MISSING: Code = Code::warning("RTE0029");
/// Rectangles of a route guide file on routing layers below the lowest layer of the route.
pub const GUIDE_BELOW_MIN: Code = Code::note("RTE0031");
/// A route guide rectangle does not cover whole `GCell`s of the grid given.
pub const GUIDE_OFF_GRID: Code = Code::error("RTE0032");
/// A routing layer has no resistance, so the cost of the wire of a layer is off.
pub const LAYER_NO_R: Code = Code::note("RTE0033");

/// The capacity reserve is on: the free tracks are derated by pins and local wiring.
pub const RESERVE: Code = Code::note("RTE0034");
/// A layer of `route.estimate.reserve_layers` is not a routing layer of the estimate.
pub const RESERVE_LAYER: Code = Code::error("RTE0035");
/// `route.estimate.reserve_min` is above `reserve_max`.
pub const RESERVE_ORDER: Code = Code::error("RTE0036");
/// Wrong-way wiring is off on a layer with rules for wires against its direction.
pub const WRONG_WAY_RULES: Code = Code::note("RTE0038");
/// A clip has more search states than a clip may have.
pub const CLIP_TOO_LARGE: Code = Code::warning("RTE0040");
/// The repair of the detailed route stopped by one of its rules.
pub const REPAIR_STOP: Code = Code::note("RTE0041");
/// The layer detail of the rows of routing shows the lowest layers only.
pub const LAYERS_CUT: Code = Code::note("RTE0042");

/// The saved rows of the repair cannot be used.
pub const SAVED_ROWS: Code = Code::error("RTE0043");

/// A wire of the guides has no track in its `GCell`.
pub const NO_TRACK_IN_GCELL: Code = Code::warning("RTE0044");

/// The wire and the demand of a routing run against its usable capacity.
pub const DEMAND_SUMMARY: Code = Code::note("RTE0045");
/// The demand and the use of one routing layer.
pub const DEMAND_LAYER: Code = Code::note("RTE0046");
/// The resource model given to an estimator is on another grid or has other layers than its router.
pub const ESTIMATOR_MODEL: Code = Code::error("RTE0047");
/// The estimator given to `route.estimate` does not give what it reads.
pub const ESTIMATE_NEEDS: Code = Code::error("RTE0048");
/// An update of an estimator names dirty nets for a view with another net count.
pub const ESTIMATOR_NET_COUNT: Code = Code::error("RTE0049");
/// `route.estimate.reserve_layers` names the layer the pin accesses land on.
pub const RESERVE_ACCESS_LAYER: Code = Code::warning("RTE0050");
/// The repair of the detailed route was stopped by a cancel and kept its best state.
pub const REPAIR_CANCELLED: Code = Code::warning("RTE0051");
/// The guide of a net does not join its pins.
pub const GUIDE_NET_SPLIT: Code = Code::warning("RTE0052");
/// The `instantgr` engine has no GPU to run on.
pub const GPU_NEEDED: Code = Code::error("RTE0053");
/// The `instantgr` engine cannot take the grid, or the GPU reported an error.
pub const GPU_FAILED: Code = Code::error("RTE0054");
/// The antenna repair made its hops: the counts.
pub const ANTENNA_REPAIRED: Code = Code::note("RTE0058");
/// Gates keep an antenna violation after the repair, with the reasons.
pub const ANTENNA_LEFT: Code = Code::warning("RTE0059");
/// Antenna violations remain and the step requires none.
pub const ANTENNA_REMAINS: Code = Code::error("RTE0055");
/// The design has no regular wiring to repair.
pub const ANTENNA_NO_WIRING: Code = Code::error("RTE0056");
/// A shape that an antenna repair plan removes is not in the store of the design.
pub const ANTENNA_STORE: Code = Code::error("RTE0057");
/// The antenna repair rounds ended: the stop, the rounds and the figures.
pub const ANTENNA_ROUNDS: Code = Code::note("RTE0074");
/// A round of the antenna repair was taken back, with its cause.
pub const ANTENNA_ROUND_BACK: Code = Code::warning("RTE0075");
/// Antenna violations remain after the rounds and the step requires none.
pub const ANTENNA_ROUNDS_REMAIN: Code = Code::error("RTE0076");
/// A bad parameter of `route.repair_antennas`.
pub const ANTENNA_ROUNDS_PARAM: Code = Code::error("RTE0077");
/// Nets of the detailed route or the ECO still hold a loop.
pub const LOOPS_LEFT: Code = Code::warning("RTE0078");
/// Held hops of nets were released in a round of the antenna repair.
pub const ANTENNA_HOLD_RELEASED: Code = Code::note("RTE0079");
/// A round of the antenna repair with hops against other wiring ran again with legal hops only.
pub const ANTENNA_FALLBACK: Code = Code::note("RTE0080");
/// The rounds of `route.repair_setup` ended: the stop, the rounds and the figures.
pub const SETUP_ROUNDS: Code = Code::note("RTE0081");
/// A round of `route.repair_setup` was taken back, with its cause.
pub const SETUP_ROUND_BACK: Code = Code::warning("RTE0082");
/// A bad parameter of `route.repair_setup`.
pub const SETUP_ROUNDS_PARAM: Code = Code::error("RTE0083");
/// Supply nets with I/O pins are left to the power grid and get no route.
pub const SUPPLY_NOT_ROUTED: Code = Code::note("RTE0084");
/// The repair of the detailed route stopped on its stall rule.
pub const REPAIR_STALL: Code = Code::warning("RTE0085");
/// A routing layer with several masks whose tracks have none: the router gives no mask there.
pub const LAYER_NOT_MASKED: Code = Code::warning("RTE0086");
/// The antenna repair gives its hops masks and does not judge their mask rules.
pub const HOP_MASKS_UNJUDGED: Code = Code::note("RTE0087");
/// `route.eco` gave nets whose wiring it keeps the masks of their lines.
pub const ECO_MASKS_GIVEN: Code = Code::note("RTE0088");
/// `route.eco` on a design with no regular wiring.
pub const ECO_NO_WIRING: Code = Code::error("RTE0060");
/// `route.eco` on wiring it cannot read as the metal of a net.
pub const ECO_BAD_WIRING: Code = Code::error("RTE0061");
/// What `route.eco` found and did.
pub const ECO_SUMMARY: Code = Code::note("RTE0062");
/// The antenna diodes were inserted: the counts.
pub const DIODES_INSERTED: Code = Code::note("RTE0063");
/// The library has no antenna cell.
pub const DIODE_NO_CELL: Code = Code::error("RTE0064");
/// The library has several antenna cells and none is named.
pub const DIODE_AMBIGUOUS: Code = Code::error("RTE0065");
/// An antenna cell has no pin that adds diffusion area.
pub const DIODE_NO_DIFFUSION: Code = Code::error("RTE0066");
/// The design has filler cells, which leave no free site.
pub const DIODE_FILLERS: Code = Code::error("RTE0067");
/// Gates keep an antenna violation after the diodes, with the reasons.
pub const DIODE_LEFT: Code = Code::warning("RTE0068");
/// Antenna violations remain and the step requires none.
pub const DIODE_REMAINS: Code = Code::error("RTE0069");
/// The design has no regular wiring to protect with diodes.
pub const DIODE_NO_WIRING: Code = Code::error("RTE0070");
/// The placement is not legal after the diodes were placed.
pub const DIODE_NOT_LEGAL: Code = Code::error("RTE0071");
/// A parameter of `route.diodes` is out of range.
pub const DIODE_PARAM: Code = Code::error("RTE0072");
/// `route.diodes` was given a cell that is not in the library.
pub const DIODE_UNKNOWN_CELL: Code = Code::error("RTE0073");

/// Every code of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: GPU_NEEDED,
        summary: "the instantgr engine needs a GPU",
        explanation: "The engine `instantgr` of `route.global.engine` runs on a GPU only and has no CPU backend. The host has no GPU or no device library, or this build was made without the kernel compiler (`SC_NVCC`). No other engine runs in its place, because it would give other routes. Choose `maze` or `nthu`, or run on a host with a GPU. The message says what is missing. Severity: error.",
    },
    CodeInfo {
        code: GPU_FAILED,
        summary: "the instantgr engine failed",
        explanation: "The engine `instantgr` could not route: the grid has more routing layers with a track than its kernels hold, two neighbouring layers share a direction, the grid has fewer than 2 GCells along an axis, or the GPU reported an error (for example not enough memory, or `route.global.instantgr_device` names a GPU the host does not have). The message gives the cause. Severity: error.",
    },
    CodeInfo {
        code: DIODES_INSERTED,
        summary: "antenna diodes inserted",
        explanation: "`route.diodes` added antenna diodes at the gates that the jumper repair leaves over the limit. The message gives the diodes, the gates and nets they serve, the diodes that needed neighbours to move, the cells moved and the violations before. The wiring of the nets named in the output no longer fits the cells: run `route.eco` next. Severity: note.",
    },
    CodeInfo {
        code: DIODE_NO_CELL,
        summary: "no antenna cell in the library",
        explanation: "`route.diodes` takes its diode from the cells of the library of class `CORE ANTENNACELL` and the library has none. Load a library that has one. Severity: error.",
    },
    CodeInfo {
        code: DIODE_AMBIGUOUS,
        summary: "several antenna cells, none named",
        explanation: "The library has more than one antenna cell with a diffusion area and `route.diodes` was not given `cell`. The message lists them. Name one. Severity: error.",
    },
    CodeInfo {
        code: DIODE_NO_DIFFUSION,
        summary: "antenna cell without diffusion area",
        explanation: "An antenna cell needs one input pin with `ANTENNADIFFAREA` above zero and no gate area, because the ratio check counts the diffusion of that pin. The message names the cell. A cell named by `cell` that is a library cell but no antenna cell with such a pin is the same error. Severity: error.",
    },
    CodeInfo {
        code: DIODE_FILLERS,
        summary: "filler cells leave no free site",
        explanation: "The design has filler cells (class `CORE SPACER`), which are fixed and take every free site, so no diode could be placed and no cell may move, and `route.diodes` was given `fillers = refuse`. Run it before `finish.fillers`, or give `fillers = remove` to delete the fillers (they have no connection) in the same transaction. The message gives the count and the first filler. Severity: error.",
    },
    CodeInfo {
        code: DIODE_LEFT,
        summary: "gates keep an antenna violation after the diodes",
        explanation: "No diode fixes these gates. The message gives the count per reason and the first gate of each with its net: `no_place` (no free row space for the diode, or none within reach and no row for the fallback), `no_room` (the cells around the nearest row site could not make room for the diode within the window of the legaliser, so it would have gone far from its gate), `no_effect` (a diode does not lower the ratio of the gate) and `too_many` (the gate is over its limit with the most diodes one gate or net may get). Severity: warning.",
    },
    CodeInfo {
        code: DIODE_REMAINS,
        summary: "antenna violations remain after the diodes",
        explanation: "`route.diodes` was asked for `require = clean` and gates keep a violation. The gates and their reasons are in `RTE0068`; the design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: DIODE_NO_WIRING,
        summary: "no regular wiring for diodes",
        explanation: "`route.diodes` serves the gates of routed nets and the design has no regular wiring. Run `route.detailed` or read a routed DEF first. Severity: error.",
    },
    CodeInfo {
        code: DIODE_NOT_LEGAL,
        summary: "placement not legal after the diodes",
        explanation: "The diodes were placed and the cells around them moved by the window scope of legalisation, and the result is not legal (an overlap, a cell off its site or outside the rows). The design is unchanged. The message gives the summary of the check. Severity: error.",
    },
    CodeInfo {
        code: DIODE_UNKNOWN_CELL,
        summary: "antenna cell not in the library",
        explanation: "`cell` of `route.diodes` names a cell that the library does not have. Severity: error.",
    },
    CodeInfo {
        code: DIODE_PARAM,
        summary: "bad parameter of route.diodes",
        explanation: "`reach_um` must be a number of at least 0. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_ROUNDS,
        summary: "antenna repair rounds done",
        explanation: "`route.repair_antennas` ended. The message gives the stop (`clean`: no violation is left; `no_fix`: a round could change nothing; `stalled`: the last round did not lower the violations and was taken back; `rejected`: the last round left rule violations or open nets and was taken back; `rounds`: the bound on rounds was reached), the rounds kept and the violations before and after. Severity: note.",
    },
    CodeInfo {
        code: ANTENNA_ROUND_BACK,
        summary: "antenna repair round taken back",
        explanation: "A round of `route.repair_antennas` was taken back, so the design is as it was after the last round kept. The message gives the round and the cause: the violations did not fall, the round left more rule violations than before, or it left nets open. Severity: warning.",
    },
    CodeInfo {
        code: ANTENNA_ROUNDS_REMAIN,
        summary: "antenna violations remain after the rounds",
        explanation: "`route.repair_antennas` was asked for `require = clean` and the rounds ended with violations left. The stop and the violations are in `RTE0074`; every round is taken back and the design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_ROUNDS_PARAM,
        summary: "bad parameter of route.repair_antennas",
        explanation: "`max_rounds` must be at least 1, and `reach_um` a number of at least 0. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_REPAIRED,
        summary: "antenna repair done",
        explanation: "`route.antenna` replaced a piece of wire near each gate of the nets with an antenna violation by a hop to the routing layer above. The message gives the nets repaired, the hops, the vias and the wire length added, the violations before and after, and the rounds of planning the parallel plans needed. Severity: note.",
    },
    CodeInfo {
        code: ANTENNA_LEFT,
        summary: "gates keep an antenna violation",
        explanation: "No hop fixes these gates. The message gives the count per reason and the first gate of each: `no_higher_layer` (the layer is the top routing layer), `no_via` (the library has no via to the layer above), `no_wire` (the partial net has no wire on the layer that a hop can replace), `over_limit` (the partial net is over its limit even with its nearest wire cut off), `hop_violates` (the hop would put a violation on the layer above), `no_legal_place` (every position tried breaks a design rule), `wrong_way` (the layer above takes no wire against its direction, and the hop would be one) and `cut_layer` (the violation is on a cut layer). Severity: warning.",
    },
    CodeInfo {
        code: ANTENNA_REMAINS,
        summary: "antenna violations remain after the repair",
        explanation: "`route.antenna` was asked for `require = clean` and gates keep a violation. The gates and their reasons are in `RTE0059`, and the design has the hops that were made. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_STORE,
        summary: "antenna repair lost a shape",
        explanation: "A shape that a plan of `route.antenna` removes is not in the shape store, which was built from the same design, so the store and the wiring differ and the step stops with the design unchanged. The message names the net row. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_NO_WIRING,
        summary: "no regular wiring to repair",
        explanation: "`route.antenna` repairs routed nets with a jumper and the design has no regular wiring. Run `route.detailed` or read a routed DEF first. Severity: error.",
    },
    CodeInfo {
        code: GUIDE_NET_UNKNOWN,
        summary: "route guide of an unknown net",
        explanation: "A net name of a route guide file is not a net of the design, as the DEF writer writes the name. The message names the net. The guides belong to another design or another version of it. Severity: error.",
    },
    CodeInfo {
        code: GUIDE_LAYER_UNKNOWN,
        summary: "route guide on an unknown layer",
        explanation: "A rectangle of a route guide file names a layer that is neither a routing layer from `min_layer` to `max_layer` nor a routing layer below `min_layer`. The message names the net and the layer. Severity: error.",
    },
    CodeInfo {
        code: GUIDE_OUTSIDE_DIE,
        summary: "route guide outside the die",
        explanation: "A rectangle of a route guide file reaches outside the die of the design. The message names the net and gives the rectangle. Severity: error.",
    },
    CodeInfo {
        code: GUIDE_BELOW_MIN,
        summary: "route guide rectangles below the route",
        explanation: "Rectangles of a route guide file lie on routing layers below `min_layer`. They are the stack down to a pin, which the pin access of detailed routing makes itself, so they are skipped. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: RESERVE,
        summary: "capacity reserve for pins and local wiring",
        explanation: "The router plans with a share of the free tracks of each GCell, not with all of them: the share falls from `route.estimate.reserve_max` to `reserve_min` as the pins and the wire of the nets in the GCell grow (the soft capacity of SPRoute 2.0). The message names the layers, the range of the shares, the pins and the DBU of wire counted. Overflow is counted against the planned capacity. Set `reserve_max` and `reserve_min` to 1 to plan with all free tracks. Severity: note.",
    },
    CodeInfo {
        code: RESERVE_LAYER,
        summary: "reserve layer is not a routing layer",
        explanation: "A name in `route.estimate.reserve_layers` is not one of the routing layers from `min_layer` to `max_layer`. The message names it and lists the layers. Severity: error.",
    },
    CodeInfo {
        code: RESERVE_ORDER,
        summary: "reserve minimum above maximum",
        explanation: "`route.estimate.reserve_min` is above `reserve_max`, so the share of free tracks would rise with the pins and the wire instead of falling. The message gives both values. Set `reserve_min` to at most `reserve_max`. Severity: error.",
    },
    CodeInfo {
        code: RESERVE_ACCESS_LAYER,
        summary: "reserve asked for on the layer of the pin accesses",
        explanation: "A name in `route.estimate.reserve_layers` is the routing layer that the pin accesses land on (the layer above the pin layer of the library, `met1` on sky130). That layer takes no reserve: each pin access is static demand of half a track in its tile instead, so the reserve would count the pins twice. The reserve is not applied to it; the other layers named are. The message names the layer. Remove the name to silence the warning. Severity: warning.",
    },
    CodeInfo {
        code: REPAIR_CANCELLED,
        summary: "the repair of the detailed route was cancelled and kept its best state",
        explanation: "`route.detailed` was cancelled (SIGINT or SIGTERM of `siliconcraft run`, or a cancel of the session) while its repair ran, after its first iteration ended. The repair stopped at its next check, dropped the iteration it was in and ended as at its last row: the state with the fewest violations of the iterations that ended is stored, checked and written with its violation report and metrics. The message gives the last iteration that ended, the iteration whose state is kept and its violations. The step ends, and the run ends after it as cancelled, so no later step runs on a route that did not finish. Run the step again, or set `route.detailed.iterations`, to route further. Severity: warning.",
    },
    CodeInfo {
        code: GUIDE_NET_SPLIT,
        summary: "route guide that does not join the pins of its net",
        explanation: "`io.read_guides` stores, per net, one tree inside its guide that joins its pins. The guide of some nets does not: a pin lies in a GCell that the guide does not cover, or the cells of the guide that hold pins are not connected through the cells and layers of the guide. The pins the tree does not reach are left out of it, and the detailed router joins them without the guide. The message gives the count of such nets, their pins left out and the first net names. Severity: warning.",
    },
    CodeInfo {
        code: ECO_NO_WIRING,
        summary: "ECO routing of a design with no wiring",
        explanation: "`route.eco` starts from the regular wiring of a detailed route and the design has none. Run `route.detailed` first, or read a routed DEF. Severity: error.",
    },
    CodeInfo {
        code: ECO_BAD_WIRING,
        summary: "wiring that ECO routing cannot read",
        explanation: "A regular wire or via of a net is not metal the detailed router makes: a wire that is not straight along the tracks, one whose width is not the width of its layer (also the wider one that a technology has for wires against the direction, which the router does not make), one on a layer outside the routing layers of the global route, or a via that is none of the vias of the technology. `route.eco` keeps the metal of the nets that did not change shape by shape and cannot keep what it cannot read. The message gives the count and the first net. Route the net again with `route.detailed`, or remove its wiring. Severity: error.",
    },
    CodeInfo {
        code: ECO_SUMMARY,
        summary: "what the ECO routing found",
        explanation: "The nets `route.eco` found changed from the wiring of the design: nets with no wiring, nets whose pins the wiring does not join (a pin added or moved), nets with wiring that joins no pin, and nets that are gone and whose wiring is removed. The message gives the counts and the first net of each kind. Severity: note.",
    },
    CodeInfo {
        code: WRONG_WAY_RULES,
        summary: "wrong-way wiring off on a layer with rules for wires against its direction",
        explanation: "`route.detailed.wrong_way_factor` is above 0 and a routing layer has a `LEF58_WIDTHTABLE`, a `LEF58_SPACING` or a `LEF58_MINWIDTH` with `WRONGDIRECTION`, which set widths and spacings for wires against the direction of the layer. Neither the rule checker nor the marks of the search check them, so a step there could break them unseen. Wires on the layer keep to its direction. The message names the layer. Set `wrong_way_factor` to 0 to silence the note. Severity: note.",
    },
    CodeInfo {
        code: CLIP_TOO_LARGE,
        summary: "clip with too many search states",
        explanation: "A clip of the repair (row 0 included) needs more search states than one clip may hold (2^30), so it was not routed and the old metal of its nets stays: the nets of a clip in row 0 stay open (`RTE0023`). The nodes of a clip grow with its tracks and with the access points of its pins (`route.pin_access.candidates`). The message gives the count of such clips. Lower `route.pin_access.candidates`. Severity: warning.",
    },
    CodeInfo {
        code: ANTENNA_HOLD_RELEASED,
        summary: "held hops released in an antenna repair round",
        explanation: "A round of `route.repair_antennas` made hops against the wiring of other nets and held them while `route.eco` moved that wiring. The hops of the rounds kept before are held too, also in a round that made none. After an ECO run the held metal of some nets was not whole, had a hop end with no metal of the net below it, had a rule violation on it, or was not in the input of the ECO (a net with fewer than two accessible pins), so the hold of those nets was released and, when a run was left for it, the ECO ran again without it. The message gives the round, the count of nets and the first one. The gates of a released net that its hop no longer serves are left to the diodes in the rounds after. Severity: note.",
    },
    CodeInfo {
        code: ANTENNA_FALLBACK,
        summary: "antenna repair round runs again with legal hops only",
        explanation: "A round of `route.repair_antennas` that made hops against the wiring of other nets could not stay: the ECO refused the wiring (`RTE0060`, `RTE0061` or no global route), the round was stalled or rejected, or a hold of a hop of this round failed with no release left. The round is taken back and runs again, and so do the rounds after it, with the hops that break no rule only; the hops of the rounds kept before stay held. The message gives the round and the cause. Severity: note.",
    },
    CodeInfo {
        code: SETUP_ROUNDS,
        summary: "the rounds of the setup repair on the routed design ended",
        explanation: "The rounds of `route.repair_setup` ended. The message gives the stop (`met`: the design meets setup at the start, nothing ran; `no_fix`: a round changed no cell; `stalled`: a round did not raise the worst setup slack and the total negative slack, and is taken back; `rejected`: a round left a net open, more rule violations than the state it started from, or hold below its floor (0 for a start at or above 0, else the start), and is taken back; `rounds`: `max_rounds` rounds were kept) and the worst setup slack, the total negative slack and the worst hold slack at the start and at the end, all read on the extracted wires. Severity: note.",
    },
    CodeInfo {
        code: SETUP_ROUND_BACK,
        summary: "a round of the setup repair was taken back",
        explanation: "A round of `route.repair_setup` (setup repair, placement of the changed cells, ECO routing, extraction) was undone completely because it did not give a better state than the one it started from: it left a net open, left more rule violations, left hold below its floor (0 for a start at or above 0, else the start), or did not raise the worst setup slack or the total negative slack. The message gives the round and the cause. The design is the state before the round. Severity: warning.",
    },
    CodeInfo {
        code: SETUP_ROUNDS_PARAM,
        summary: "bad parameter of the setup repair on the routed design",
        explanation: "`max_rounds` of `route.repair_setup` is below 1. Severity: error.",
    },
    CodeInfo {
        code: SUPPLY_NOT_ROUTED,
        summary: "supply nets with I/O pins are not routed",
        explanation: "A net the design records as power or ground (a supply net of the power grid, or a net with a `USE POWER` or `USE GROUND` of the DEF file on the net or on one of its I/O pins) belongs to the power grid, not to the signal router. `route.detailed` gives the net no route, and its metal stays an obstacle for the other nets. Its I/O pins are connected by the special wiring of the power grid; a design without special wiring leaves them unconnected, and they are not counted as open. A signal pin of a cell on such a net cannot be connected: the net counts as open (`RTE0023`). The message gives the count of such nets with an I/O pin. Severity: note.",
    },
    CodeInfo {
        code: REPAIR_STALL,
        summary: "the repair of the detailed route made no progress over a block of rows",
        explanation: "The repair of `route.detailed` (or of `route.eco`) stopped on its stall rule, a rule of ours and not of the published router. A block is the rows from one row that rips up every net to the row before the next. After the last row of a block, the least count of violations of all rows so far was at least `route.detailed.stall_violations` and fell by less than `route.detailed.stall_share` of the least count at the end of the block before. More rows are unlikely to route the design. The message gives the row, the least count, the count at the end of the block before and the two knobs. The state with the fewest violations is kept. Set `route.detailed.stall_violations` to 0 to run the whole table. Severity: warning.",
    },
    CodeInfo {
        code: LAYER_NOT_MASKED,
        summary: "a layer with several masks gets none, because not all its tracks have one",
        explanation: "The detailed router gives a wire the mask of its track, so a routing layer with several masks (`MASK` of the technology LEF) gets masks only when all its tracks in the preferred direction have one. This layer has tracks without a mask (or only the default tracks, which have none). The router gives its wires no mask there and reads the mask rules of the layer for every mask, so `route.check` reports those wires (`DRC0025`). Give the tracks masks with `floorplan.tracks`, or with `MASK` of `TRACKS` in the DEF file. Severity: warning.",
    },
    CodeInfo {
        code: HOP_MASKS_UNJUDGED,
        summary: "the antenna repair does not judge the mask rules of its hops",
        explanation: "`route.antenna` gives the wires and vias of a hop the masks of their lines, and keeps the mask of the wire it splits. Its legality check of a hop reads no masks: a rule that holds for one mask only is not judged there. `route.eco` and `route.check` judge the result. Severity: note.",
    },
    CodeInfo {
        code: ECO_MASKS_GIVEN,
        summary: "ECO routing gave kept wiring its masks",
        explanation: "On a layer whose tracks have masks, a wire has the mask of its line. `route.eco` found nets whose wiring it keeps but whose wires or vias have no mask or another one, and wrote them again with the same shapes and the masks of their lines. The message gives the count of nets. Severity: note.",
    },
    CodeInfo {
        code: LOOPS_LEFT,
        summary: "nets keep a loop in their wiring",
        explanation: "After `route.detailed` or `route.eco`, the routes kept hold nets with a loop: two points joined by more than one way. The repair takes out the metal that only closes a loop, after each iteration. A net stays as it is when the check cannot judge it (its pins are not joined in the graph of its wires and vias, or taking the metal away would open the net by its shapes), and in the last iteration a removal that would leave more violations than before is taken back. The wiring is as valid as the rule check says; the loops are extra metal and extra capacitance. The message gives the count and the first three nets. Severity: warning.",
    },
    CodeInfo {
        code: REPAIR_STOP,
        summary: "the repair of the detailed route stopped",
        explanation: "The repair of `route.detailed` ended before it was clean. The message names the rule that stopped it (`iterations`: the last row of the table of the repair that runs is done; `settled`: an ECO has no changed net open and no more violations than the design had before the change, and some are left; `open`: an ECO has no violation left but a changed net is still open, and the rows from 3 on, which run only at violations, do not route it again; `stall`: no progress over a block of rows, see `RTE0085`), the level of effort, the last iteration and the violations of that iteration. The state with the fewest violations is kept. A higher `effort` runs more rows; a lower one stops sooner. Severity: note.",
    },
    CodeInfo {
        code: LAYERS_CUT,
        summary: "the layer detail of the routing rows shows the lowest layers",
        explanation: "The loop rows of global and detailed routing carry one bar per routing layer (the use of its tracks in global routing, its wire length in detailed routing), and a row has room for 12 of them. The design has more routing layers, so the bars show the lowest 12. The message gives the layer count. The rows and the routes are not changed. Severity: note.",
    },
    CodeInfo {
        code: SAVED_ROWS,
        summary: "the saved rows of the repair cannot be used",
        explanation: "The detailed repair was asked to save its state after each row (`route.detailed.save_rows`) or to go on at a row (`route.detailed.start_row`), and the request cannot be met: a file is missing for it, the file is no file of saved rows, it is damaged, it belongs to another design, or it holds another row than the one before `start_row`. The message names the cause. The routing is not run. Severity: error.",
    },
    CodeInfo {
        code: NO_TRACK_IN_GCELL,
        summary: "a wire of the guides has no track in its GCell",
        explanation: "Track assignment puts each wire of the guides on a track inside the GCell of its first cell, and on a one-direction layer inside the part of it where a via to a neighbouring layer stays in the die. The wire has no such track, so it stays unplaced; the reference stops here. The message gives the count and the first net, layer and GCell. Give the layer tracks (`floorplan.init` or `TRACKS` in the DEF) with a pitch below the GCell side. Severity: warning.",
    },
    CodeInfo {
        code: DEMAND_SUMMARY,
        summary: "wire and demand against usable capacity",
        explanation: "The wire of the placement and the demand of the routes over the usable capacity of the grid, which is the free track length of the layers as the router counts it (edges between GCells, blockers taken out, `route.estimate.coarsen` and the reserve applied). The message gives the wire ratio (the half-perimeter wirelength over the capacity), the demand ratio (the demand over the capacity), the detour factor (the demand over the half-perimeter wirelength) and the raw capacity, the track length inside the core before blockers and reserve. A ratio over no capacity or no wire is `n/a`. Severity: note.",
    },
    CodeInfo {
        code: DEMAND_LAYER,
        summary: "demand and use of a routing layer",
        explanation: "One line for each routing layer of the run: its direction, the demand over the usable capacity, the raw capacity, the 95th percentile and the peak of the use of the GCells that have capacity on the layer (demand over free track length of the GCell edge), and the overflow in um and in GCells. Severity: note.",
    },
    CodeInfo {
        code: ESTIMATOR_MODEL,
        summary: "resource model does not match the estimator",
        explanation: "A congestion estimator of `sc-route` routes on the grid and the layers it was built with, and the resource model of the update has another grid or another number of layers, so its capacity is not the one the router plans with. The message gives both sizes. Severity: error.",
    },
    CodeInfo {
        code: ESTIMATOR_NET_COUNT,
        summary: "dirty nets for a view with another net count",
        explanation: "An estimator keeps one route per net of the view it last estimated, and an update with a list of dirty nets cannot take a view with more or fewer nets, because the nets added or removed have no old route to replace. Update with every net dirty (`DirtySet::All`) instead. The message gives both counts. Severity: error.",
    },
    CodeInfo {
        code: ESTIMATE_NEEDS,
        summary: "the estimator does not give what route.estimate reads",
        explanation: "`route.estimate` reads the demand of every layer and tile of the final routes at the cost of a step, and the estimator given gives a summed demand or costs more. The message names the estimator, what it gives and what the step needs. There is no fallback to another map. Severity: error.",
    },
    CodeInfo {
        code: LAYER_NO_R,
        summary: "no resistance for the cost of a layer",
        explanation: "`route.estimate.layer_r_weight` is above 0 and a routing layer has no resistance in the library, so wire costs the same on every layer and the lowest layers win until they are full. The message names the layers. Give the resistance in the LEF or with the `layer_rc` parameter of `lib.build`. Severity: note.",
    },
    CodeInfo {
        code: GUIDE_OFF_GRID,
        summary: "route guide rectangle off the grid",
        explanation: "A corner of a rectangle of a route guide file is not a corner of the GCell grid of `tile_um`, so the rectangle does not cover whole GCells. The file was written on another grid: give its GCell side. The message names the net and gives the rectangle. Severity: error.",
    },
    CodeInfo {
        code: GUIDE_NET_MISSING,
        summary: "nets without a route guide",
        explanation: "Nets with two or more connections have no guide in the route guide file, so detailed routing has nothing to follow for them and leaves them open. The message gives the count and the first names. Severity: warning.",
    },
    CodeInfo {
        code: GRID_TOO_LARGE,
        summary: "GCell grid too large for the router",
        explanation: "The router keeps a GCell column or row in 16 bits, so a grid may have at most 65535 columns and 65535 rows. The message gives the columns and rows. Use larger tiles or `route.estimate.coarsen`. Severity: error.",
    },
    CodeInfo {
        code: NO_LAYER_PAIR,
        summary: "no horizontal or no vertical routing layer",
        explanation: "Pattern routing needs at least one routing layer with horizontal tracks and one with vertical tracks in the layer range, so that an L shape can turn. The message names the direction that is missing. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_LAYERS,
        summary: "too many routing layers",
        explanation: "The layer assignment keeps a layer in 8 bits and its tables grow with the square of the layer count; it takes at most 32 routing layers. The message gives the count. Severity: error.",
    },
    CodeInfo {
        code: PIN_OUTSIDE_GRID,
        summary: "pin outside the GCell grid",
        explanation: "A pin of a net lies outside the area of the GCell grid (the die), so it has no GCell. The message gives the net and the pin position in database units. Severity: error.",
    },
    CodeInfo {
        code: DEMAND_RANGE,
        summary: "wire demand of a GCell beyond its range",
        explanation: "The router keeps the wire demand of a GCell on a layer as a 32-bit count of database units, and the routes put more wire than that into one GCell. Use smaller tiles. Severity: error.",
    },
    CodeInfo {
        code: PIN_LAYER,
        summary: "pins taken on one layer",
        explanation: "The routing estimate puts every pin on the lowest routing layer of the library and counts a via stack from there to the first wire of the net. The pin layer of each master pin is not read yet. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: NET_COUNT,
        summary: "reroute names a net the router does not have",
        explanation: "An incremental reroute takes the nets of the view the router was built on. A dirty net beyond them, or a view with another net count, needs a new router and a full estimate. The message gives both counts. Severity: error.",
    },
    CodeInfo {
        code: OVERFLOW_LEFT,
        summary: "global routing left overflow",
        explanation: "Rip-up and reroute stopped before every edge had its demand within its free track length on every layer: the main stage ended at its overflow threshold or at `route.global.iterations` and the refinement stage then reached `route.global.refine_iterations`, or every net on overflow spans more than `route.maze.max_nodes` nodes and none could be rerouted. The best state seen is kept. The message gives the overflow, the edge and layer pairs with overflow, the iterations and why it stopped. More iterations, a larger margin, more layers or a placement with less local density may remove it. Severity: warning.",
    },
    CodeInfo {
        code: MAZE_TOO_LARGE,
        summary: "nets too large for the maze kept their route",
        explanation: "A maze search covers the box of a net's pins, grown by a margin, on every routing layer, and takes at most `route.maze.max_nodes` nodes. The pins of the nets counted in the message alone span more, so they kept their pattern route though it crosses overflow. Raise `route.maze.max_nodes` to route them by maze, at 24 bytes per node per task. Severity: note.",
    },
    CodeInfo {
        code: SCHEDULE,
        summary: "the negotiation schedule of global routing",
        explanation: "Rip-up and reroute prices wire by the cost of NTHU-Route 2.0 (base cost, plus history times a penalty on the demand over the capacity, with the constants of the paper). The message gives the values in use: the threshold and bound of the main stage, the bound of the refinement stage, the box margin and its growth, the node bound and the margin of a search and the schedule of regions and bulk batches. They are our own proposed values (`route.global.*`, `route.maze.max_nodes`), except `route.global.refine_margin_growth`, which is the published value. Severity: note.",
    },
    CodeInfo {
        code: NO_ACCESS,
        summary: "pin without an access point",
        explanation: "A pin that has a net has no access point the detailed router could end on: no via or planar stub fits at any coordinate of the pin, or every point is blocked by a fixed shape or a neighbour at this instance. The message names the pin, the instance, the master and the reason. Severity: error.",
    },
    CodeInfo {
        code: NO_ACCESS_UNCONNECTED,
        summary: "unconnected pin without an access point",
        explanation: "A pin without a net has no access point. The router does not need one until the pin gets a net. The message names the pin, the instance, the master and the reason. Severity: note.",
    },
    CodeInfo {
        code: ACCESS_CONFLICT,
        summary: "chosen access points conflict",
        explanation: "The selection left two chosen access points of different pins that break a rule when both have their vias: no choice without a conflict exists, or the program over patterns of `route.pin_access.selection` could not see the pair. The message names both pins. Severity: warning.",
    },
    CodeInfo {
        code: ACCESS_FILE,
        summary: "access data file not readable",
        explanation: "An access data file of `route.pin_access` could not be written or read: a format other than the one this build writes, a malformed body or an index out of range. The message says which. Severity: error.",
    },
    CodeInfo {
        code: ACCESS_BLOCKED,
        summary: "chosen access point blocked",
        explanation: "The chosen access point of a pin is blocked by a fixed shape near this instance, or by the fixed metal of a neighbour, while the pin has another point: the patterns of the instance offered no other choice. The message names the pin. Severity: warning.",
    },
    CodeInfo {
        code: NO_CLEAN_PATTERN,
        summary: "no clean access pattern",
        explanation: "The access pattern program found no pattern of a master, in an orientation and track offset, whose vias together break no rule; the instances use the pattern with the least violation found. The message names the master. Severity: warning.",
    },
    CodeInfo {
        code: OFF_TRACK_ONLY,
        summary: "pins with off-track access points only",
        explanation: "Some master pins have only access points off the tracks in some orientation and offset, so the detailed router needs extra grid nodes for them. The message gives the count and the first pin; the report file of `route.pin_access` has the point types of each. Severity: note.",
    },
    CodeInfo {
        code: NO_LAYER_VIA,
        summary: "a layer pair has no via",
        explanation: "The technology lists no via and no generate rule between two neighbouring layers of the routing range, so no route can change between them. Add one to the technology LEF or change `min_layer` and `max_layer` of `route.global`. Severity: error.",
    },
    CodeInfo {
        code: NOT_ALTERNATING,
        summary: "routing layers are not alternating",
        explanation: "The graph of the detailed router crosses the tracks of neighbouring layers, so they must run in different directions. Change the routing range of `route.global`. Severity: error.",
    },
    CodeInfo {
        code: NO_GUIDES,
        summary: "no global route",
        explanation: "The detailed router follows the stored global route of a design and there is none. Run `route.global` first. Severity: error.",
    },
    CodeInfo {
        code: OPEN_NETS,
        summary: "nets left open",
        explanation: "After the pass the shapes of these nets do not connect all their pins, read from the shapes alone. A net with two pins or more of which fewer than two have access is not routed and counts as open. The message gives the count of open nets, the count of pins without access and the first names of the open nets, or of the pins without access when no net is open. Severity: warning.",
    },
    CodeInfo {
        code: NO_TRACKS,
        summary: "a routing layer has no tracks",
        explanation: "The router needs the tracks of each layer of the range. Set them with `floorplan.init` or `TRACKS` in the DEF. Severity: error.",
    },
    CodeInfo {
        code: PORT_NO_ACCESS,
        summary: "a port of a must-join pin has no access",
        explanation: "A pin has the LEF property `LEF58_MUSTJOINALLPORTS` and several ports, it has a net, and one of the ports has no access point: no shape of it takes a legal via or wire, alone or next to the points of the other pins. The message names the instance, the pin and the port. The other ports are routed; this one stays without a connection. Severity: warning.",
    },
    CodeInfo {
        code: WIRED_ALREADY,
        summary: "the design already has regular wiring",
        explanation: "Detailed routing routes a design without regular wiring and removes none. Read the placed DEF without `NETS` wiring. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn every_code_is_valid_and_matches_its_severity_sentence() {
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("RTE"));
            let sev = c.code.severity().expect("constant has a severity");
            let want = format!("Severity: {}.", format!("{sev:?}").to_lowercase());
            assert!(c.explanation.ends_with(&want), "{}", c.code.as_str());
        }
    }

    #[test]
    fn codes_are_unique() {
        let mut seen: Vec<&str> = CODES.iter().map(|c| c.code.as_str()).collect();
        let n = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), n);
    }
}
