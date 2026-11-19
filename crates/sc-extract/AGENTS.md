# sc-extract

## Purpose

Layer 3, see `xtask/layers.toml`. Builds the RC networks of routed nets from their segments and vias (`extract`): the graph of nodes and resistors per net (`network.rs`) and the capacitance of each wire piece from the OpenRCX pattern tables (`cap.rs`, `sc_rcx_rules::Rules::lookup`) and the diagonal capacitance (`diag.rs`). The wire resistance comes from the `RESOVER` rows of the rules (`Rules::res_per_um`). It returns the networks for `Txn::set_parasitics`; it writes nothing itself.

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-drc`, `sc-kernel`, `sc-rcx-rules` and `rstar` (the neighbour index of each layer; the same crate and version as `sc-drc`). From `sc-drc`: the rectangle of a wire (`extract::seg_rect_at`) and the shapes of vias, the touching pairs and the union-find of the antenna check (`antenna::union`); connectivity and the attach of pins are decided on these shapes, not by a second implementation. Never on `sc-app`; the command is in `sc-app`.
- Codes use the prefix `EXT`, in `codes.rs`. `sc-app` registers them.
- The database stores no connectivity: nodes come from the coordinates of segment ends, via points and pin points, per layer. Do not add a connectivity table for this.
- Test: `nix develop -c cargo nextest run -p sc-extract`.

## Invariants

- Per net in parallel (`try_map_costed`, cost = segments, vias and pins of the net), output in net order, identical at any thread count. Nothing iterates a hash map. Peak memory is the shared neighbour index (one tree per metal layer, the size of the routed shapes), the entries of the diagonal pass (materialised for the whole design before the net pass, a few per wire) plus, per thread, the working set of its current net, so threads times the largest net.
- No silent defaults: a layer without a metal number, a missing table or a missing resistance gives a diagnostic naming net, layer and context (folded over nets, in input order), never a quiet zero.
- Every term is computed as OpenRCX computes it, and a change is checked per term against OpenRCX (`bench timing-correlate --parasitics extracted`, the `terms` parameter of `route.extract`), not by the net total: the wire is its centre line plus the extensions (`Wire::reach`), metal above and below is the pixel cover of `cap::cover_runs` read on the row of the lower edge, the low side of a pair takes the row of its low neighbour (supply wiring too) as source, and a via adds no capacitance. A change of one of them needs the source lines of OpenRCX on the design page and a per-term table.
- Wire resistance is the `RESOVER` value per um times the length of the wire box, scaled by the default width over the width for a wider wire only; a via has its library resistance once.
- The diagonal pass (`diag.rs`) puts the wires in their tracks in parallel (strips of tracks, a parallel stable sort, track starts in chunks) and runs over the tracks of every metal in parallel (a track is the unit of the forward-only cursor of `getDgOverlap`), largest first by length. What stays serial is a memory copy of the entries, the merge of the track starts (the number of tracks) and the counting sort of the entries by net. The order of the groups and of the wires in them is a total order, the same at any thread count.
- Coupling capacitance is added to the capacitance to ground (`COUPLING_FOLDED`). The networks have no coupling capacitors.
- A wire end on nothing is a node with its resistance and capacitance, never dropped.
- Connectivity and the attach of pins come from the shapes (touching on a layer), never from a nearest-wire search; a pin attaches only on the layers of its shapes.
- Neighbours are shapes on the same layer within `cc_model` (10) tracks of the layer (`LayerTech::window`), found through the tree, never by looping over all segments. A shape of the same net is a neighbour too (it takes the position; half the fringe to each wire in a context, the fringe to the lower wire only over the substrate, no coupling), but only when it runs in the direction of the wire. The neighbourhood of a low neighbour is read only where it is the nearest.

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one.
