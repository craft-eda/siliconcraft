# sc-extract

## Purpose

Layer 3, see `xtask/layers.toml`. Builds the RC networks of routed nets from their segments and vias (`extract`): the graph of nodes and resistors per net (`network.rs`) and the capacitance of each wire piece from the OpenRCX pattern tables (`cap.rs`, `sc_rcx_rules::Rules::lookup`) and the diagonal capacitance (`diag.rs`). The wire resistance comes from the `RESOVER` rows of the rules (`Rules::res_per_um`). It returns the networks for `Txn::set_parasitics`; it writes nothing itself. A second entry, `extract_model`, takes both from a `WireModel` (`model.rs`), which is asked for a piece with its whole neighbourhood: `around.rs` cuts the wires, asks and shares the coupling out, `coupled.rs` is the result (`Extraction`: ground and couplings per net, `folded`, `pairs`, `coupled`, coverage). `file_model.rs` is the `WireModel` of an interconnect model file (`sc-rckit`, `sc-rcmodel`), which `route.extract` takes with `model`: layers by name, masks and vias; its choices are at the top of the file and on the design page.

- Depends on `craft-api`, `craft-core`, `craft-db`, `sc-drc`, `craft-kernel`, `sc-rckit`, `sc-rcmodel`, `sc-rcx-rules` and `rstar` (the neighbour index of each layer; the same crate and version as `sc-drc`). From `sc-drc`: the rectangle of a wire (`extract::seg_rect_at`) and the shapes of vias, the touching pairs of the antenna check (`antenna::union`); connectivity and the attach of pins are decided on these shapes, not by a second implementation. Never on `sc-app`; the command is in `sc-app`.
- Codes use the prefix `EXT`, in `codes.rs`. `sc-app` registers them.
- The database stores no connectivity: nodes come from the coordinates of segment ends, via points and pin points, per layer. Do not add a connectivity table for this.
- `cells.rs` is the metal of placed cells for a wire model: one index per library cell and layer in its own frame, and one box per placed cell; never copy shapes out per instance. `around.rs` asks it beside and across a wire, not for the resistance. The tables do not see cells.
- What metal does to a wire is the rule of `sc_rcmodel::rule`. This crate says which metal is where and whose it is; do not write a second rule here, and do not fit one to nets.
- Test: `./dev cargo nextest run -p sc-extract`.

## Invariants

- Per net in parallel (`try_map_costed`, cost = segments, vias and pins of the net), output in net order, identical at any thread count. With a model the strips of one net are tasks of 64, because a supply net can have most of the strips; what they add is logged and summed in the order of the strips, so the bits are those of one task. Nothing iterates a hash map. Peak memory is the shared neighbour index (one tree per metal layer, the size of the routed shapes), the entries of the diagonal pass (materialised for the whole design before the net pass, a few per wire) plus, per thread, the working set of its current net, so threads times the largest net.
- No silent defaults: a layer without a metal number, a missing table or a missing resistance gives a diagnostic naming net, layer and context (folded over nets, in input order), never a quiet zero.
- Every term is computed as OpenRCX computes it, and a change is checked per term against OpenRCX (`bench timing-correlate --parasitics extracted`, the `terms` parameter of `route.extract`), not by the net total: the wire is its centre line plus the extensions (`Wire::reach`), metal above and below is the pixel cover of `cap::cover_runs` read on the row of the lower edge, the low side of a pair takes the row of its low neighbour (supply wiring too) as source, and a via adds no capacitance. A change of one of them needs the source lines of OpenRCX on the design page and a per-term table.
- Wire resistance is the `RESOVER` value per um times the length of the wire box, scaled by the default width over the width for a wider wire only; a via has its library resistance once.
- The diagonal pass (`diag.rs`) puts the wires in their tracks in parallel (strips of tracks, a parallel stable sort, track starts in chunks) and runs over the tracks of every metal in parallel (a track is the unit of the forward-only cursor of `getDgOverlap`), largest first by length. What stays serial is a memory copy of the entries, the merge of the track starts (the number of tracks) and the counting sort of the entries by net. The order of the groups and of the wires in them is a total order, the same at any thread count.
- Coupling capacitance is added to the capacitance to ground (`COUPLING_FOLDED`). The networks of `extract` have no coupling capacitors.
- A wire end on nothing is a node with its resistance and capacitance, never dropped.
- Connectivity and the attach of pins come from the shapes (touching on a layer), never from a nearest-wire search; a pin attaches only on the layers of its shapes.
- Neighbours are shapes on the same layer within `cc_model` (10) tracks of the layer (`LayerTech::window`), found through the tree, never by looping over all segments. A shape of the same net is a neighbour too (it takes the position; half the fringe to each wire in a context, the fringe to the lower wire only over the substrate, no coupling), but only when it runs in the direction of the wire. The neighbourhood of a low neighbour is read only where it is the nearest.

- The two entries share the graph (`network::build`), the neighbour index, `each_net` and the fold of the issues. The tables are not a `WireModel`: their results stay byte for byte those of OpenRCX's rules, so a change for the model must not reach them (compare the SPEF and the `terms` file of the routed ibex before and after).
- With a model the capacitance is that of the joined metal of the net (`strips.rs`: segments, patches and via pads, each spot once), and the strips of all nets are what the others see (`Strips`); the tables have neither pads nor joined metal, because OpenRCX does not. `Strip::stops` are the true ends of the metal; a cut, a corner and a branch are none.
- With a model: a wire is cut where a neighbour changes, never at a crossing wire. The metal of the next two layers goes to the model as rectangles, of the third as a mean. Pieces near each other share one search (`around.rs`), which changes no value. The ends of the neighbours of a strip are asked for first, with the same metal: making it ready in the rule is most of the time of a question. The cuts come last (`cut_site.rs`), when all metal is known. Coupling to the net itself is dropped, coupling to a supply net is kept with its net.
- `Couplings` holds them by node or as sums (`Keep`). A reader that needs the nodes calls `by_node` and passes its error on; it never takes sums for an empty list.
- A question without an answer is an issue with its length (`EXT0118` to `EXT0120`) and is counted in `Coverage`; the reasons are fixed texts, because they are the fold key.
- The metal around a piece comes from `around::window`, the one place for wires and cells.
- `Extraction` keeps the view of each net; only `pairs` and `coupled` make one value of two views.

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one.
