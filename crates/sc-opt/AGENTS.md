# sc-opt

## Purpose

Layer 3, see `xtask/layers.toml`; same layer as `sc-synth` (for `is_buffer` only). Owns the parts of the design-rule stage (`opt.buffer`, stage C of the synthesis flow) that need neither a timer nor a database transaction of their own: module segments of a flat net, the tree builder for the buffers of one flat net, the buffer and resize edit API and the independent self-check of an edit. The command `opt.buffer` is in `sc-app` (`opt/`), which implements `StageModel` with the timer and reads the terminals of a net.

- `segment.rs`: `Hier` (one index of a uniquified hierarchy: the instance of each module, the boundary ports and pins, the pins and ports of each net) and `Hier::segments`, the module segments of one flat net, rooted at its driver, with the post-order. A design with a module that has two instances is `OPT0003`.
- `plan.rs`: `BufferPlan` (new nets, new buffers, pin moves) and `ResizePlan`; plain data with dense local indices.
- `names.rs`: the next free `g<k>` instance name and scalar `sc_hfn<k>` net name per module. A name is free when no instance, net or port of the module has it.
- `edit.rs`: `apply` turns plans into single `Txn` operations (never `bulk`; `connect_port` only for a punched port) in plan order.
- `verify.rs`: `verify` checks a finished edit from `Txn::ops()`, the snapshot index and the design after. It never reads a plan, so a bug in a builder cannot hide itself. A failure is `OPT0004`.
- `buffers.rs`: the buffer list (`opt.buffers`) against the library (`OPT0001`, `OPT0002`, `OPT0020`).
- `tree.rs`: the plain data of the builder (`Term`, `BufferCell` with limits resolved for the net, `NetInput`, `NetBuild`) and the trait `StageModel` (one stage: a buffer, or for the driver any cell, at a place driving sinks, its load, delay and worst slew).
- `cluster.rs`, `choose.rs`, `run.rs`: `build_net`, the tree of one flat net. Segments in post-order; each level cuts the terminals in the depth-first order of their Steiner tree into clusters of one stage of the largest allowed buffer (a bisection on the prefix), picks the smallest buffer per cluster and repeats on the buffer inputs; each level must reduce the terminals (`OPT0018`); the upward rule puts a buffer between the driver or entry pin and the port-bound net; fixed port boundaries beyond one stage get one new port (port punching, `try_punch`, `OPT0032`); fixed loads that fit one stage at their centroid but not with the wire from the input side get a buffer there (`drive_far`) whose input the levels and repeaters reach; otherwise `OPT0024` (naming the failing test of `Builder::check` and why no port was punched) and the net is given up; a sink no buffer can drive goes alone behind the largest one (`OPT0016`). Logical topology orders by pin ID; a level of more than `opt.buffer.curve_terms` terminals is ordered along a Hilbert curve (`cluster::curve_order`, `hilbert_index`), not a Steiner tree, so its cost is a sort. The memory bound (threads times the arrays of the largest net) is stated in `run.rs`.
- `vg.rs`: `Vg`, the dynamic program over the Steiner tree of a segment (solutions of capacitance, required time and cost, pruned by dominance on two of them; several buffer sizes; stages checked through `StageModel`; objective least area, or the largest required time in mode `full`). `run.rs` calls it for a whole plain net with `opt.buffer.builder = vg` (`OPT0017` above `dp_sinks`, `OPT0031` without a solution) and as the repeater builder when a level cannot reduce the terminals (`OPT0018` stays for what it cannot bridge, with the reason). `NetBuild` carries the work counters. The brute-force test in `tests/it/vg.rs` mirrors the candidate slots of `Shape`; change both together.
- `sizes.rs`: `Sizes`, the groups of cells that can replace each other (the check `verify` makes of a resize, run once over the library set) and, per cell, the targets of a strictly larger area in (area, ID) order, without `synth.dont_use`, Liberty `dont_use`, special-purpose, estimated, block or function-less cells. The repair in `sc-app` upsizes only through it.
- `knobs.rs`: `opt.*` and `opt.buffer.*`, registered by `sc-app`.
- Codes use the prefix `OPT`, in `CODES`. `OPT0005`, `OPT0010` to `OPT0018`, `OPT0021` to `OPT0024`, `OPT0032`, `OPT0028`, `OPT0029`, `OPT0030` and `OPT0031` belong to the trees of `opt.buffer`, `OPT0006` to `OPT0009`, `OPT0019`, `OPT0033` (drivers left above the gain range of their fit: the count and the ten worst) and `OPT0034` (a violating net with no move left, with the reason) to its repair rounds; `apply` raises `OPT0025` (malformed plan, plans out of net order), `OPT0026` (names not scanned) and `OPT0027` (plan cell is no buffer); `OPT0004` is the self-check only and `OPT0020` the buffer list only.

## Invariants

- An edit adds instances (`g<k>`, buffers by function), scalar nets and pins, connects pins and changes masters; the one other change is a punched port (`BufferPlan::punches`: a new scalar output port of a module with one instance, bound to a new net, with the pin of that instance on a new net of the parent). No old port is rebound, no instance is deleted, no net is set constant, and `verify` refuses a bulk transaction. A net with a segment in a guarded module is skipped (`OPT0023`), so a punch never meets the guard of the database.
- `verify` is stated by the old driver: every pin that moved, and every net whose driver changed, must be driven through new buffers only by the driver the net had before, and every net on the way has exactly one driver.
- `apply` takes plans in ascending order of `BufferPlan::net` (a plan without one is not ordered).
- The builder reads only plain data and `StageModel`; it takes no timer. Limits arrive resolved per net in `BufferCell` and `DriverIn`.
- Output is a function of the inputs only: IDs and names are allocated in plan order and no hash order reaches an output.
- Arrays are sized by the net or the touched modules. The one design-sized structure is `Hier`, built once per snapshot.

## Recurring mistakes

- `Txn::connect` does not check that the net is in the instance's module; `verify` does.
- Read names with `Txn::name`, not from `Txn::design()` (#140).
