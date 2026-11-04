# sc-opt

## Purpose

Layer 3, see `xtask/layers.toml`; same layer as `sc-synth` (for `is_buffer` only). Owns the netlist edits of the design-rule stage (`opt.buffer`, stage C of the synthesis flow) that need neither a timer nor a placement: module segments of a flat net, the buffer and resize edit API and the independent self-check of an edit. No command yet; `sc-app` will call it.

- `segment.rs`: `Hier` (one index of a uniquified hierarchy: the instance of each module, the boundary ports and pins, the pins and ports of each net) and `Hier::segments`, the module segments of one flat net, rooted at its driver, with the post-order. A design with a module that has two instances is `OPT0003`.
- `plan.rs`: `BufferPlan` (new nets, new buffers, pin moves) and `ResizePlan`; plain data with dense local indices.
- `names.rs`: the next free `g<k>` instance name and scalar `sc_hfn<k>` net name per module. A name is free when no instance, net or port of the module has it.
- `edit.rs`: `apply` turns plans into single `Txn` operations (never `bulk`, never `connect_port`) in plan order.
- `verify.rs`: `verify` checks a finished edit from `Txn::ops()`, the snapshot index and the design after. It never reads a plan, so a bug in a builder cannot hide itself. A failure is `OPT0004`.
- `buffers.rs`: the buffer list (`opt.buffers`) against the library (`OPT0001`, `OPT0002`, `OPT0020`).
- `knobs.rs`: `opt.*` and `opt.buffer.*`, registered by `sc-app`.
- Codes use the prefix `OPT`, in `CODES`.

## Invariants

- An edit adds instances (`g<k>`, buffers by function), scalar nets and pins, connects pins and changes masters; nothing else. No port is added or rebound, no instance is deleted, no net is set constant, and `verify` refuses a bulk transaction.
- `verify` is stated by the old driver: every pin that moved, and every net whose driver changed, must be driven through new buffers only by the driver the net had before, and every net on the way has exactly one driver.
- Output is a function of the inputs only: IDs and names are allocated in plan order and no hash order reaches an output.
- Arrays are sized by the net or the touched modules. The one design-sized structure is `Hier`, built once per snapshot.

## Recurring mistakes

- `Txn::connect` does not check that the net is in the instance's module; `verify` does.
- Read names with `Txn::name`, not from `Txn::design()` (#140).
