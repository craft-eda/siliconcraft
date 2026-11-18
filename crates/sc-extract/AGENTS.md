# sc-extract

## Purpose

Layer 3, see `xtask/layers.toml`. Builds the RC networks of routed nets from their segments and vias (`extract`): the graph of nodes and resistors per net (`network.rs`) and the capacitance of each wire piece from the OpenRCX pattern tables (`cap.rs`, `sc_rcx_rules::Rules::lookup`). It returns the networks for `Txn::set_parasitics`; it writes nothing itself.

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-drc`, `sc-kernel`, `sc-rcx-rules` and `rstar` (the neighbour index of each layer; the same crate and version as `sc-drc`). From `sc-drc`: the rectangle of a wire (`extract::seg_rect_at`) and the shapes of vias, the touching pairs and the union-find of the antenna check (`antenna::union`); connectivity and the attach of pins are decided on these shapes, not by a second implementation. Never on `sc-app`; the command is in `sc-app`.
- Codes use the prefix `EXT`, in `codes.rs`. `sc-app` registers them.
- The database stores no connectivity: nodes come from the coordinates of segment ends, via points and pin points, per layer. Do not add a connectivity table for this.
- Test: `nix develop -c cargo nextest run -p sc-extract`.

## Invariants

- Per net in parallel (`try_map_costed`, cost = segments, vias and pins of the net), output in net order, identical at any thread count. Nothing iterates a hash map. Peak memory is the shared neighbour index (one tree per metal layer, the size of the routed shapes) plus, per thread, the working set of its current net, so threads times the largest net.
- No silent defaults: a layer without a metal number, a missing table or a missing resistance gives a diagnostic naming net, layer and context (folded over nets, in input order), never a quiet zero.
- Coupling capacitance is added to the capacitance to ground (`COUPLING_FOLDED`). The networks have no coupling capacitors.
- A wire end on nothing is a node with its resistance and capacitance, never dropped.
- Connectivity and the attach of pins come from the shapes (touching on a layer), never from a nearest-wire search; a pin attaches only on the layers of its shapes.
- Neighbours are shapes of other nets on the same layer within the largest table spacing, found through the tree, never by looping over all segments.

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one.
