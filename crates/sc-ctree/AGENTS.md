# sc-ctree

## Purpose

Layer 2, see `xtask/layers.toml`; may use `craft-kernel`, its same-layer exception. Owns the clock tree record, the extension `ctree` (`record.rs`: `ClockTreeRecord`, `Tree`, `NodeData`, `Role`, `Obj`, `TreeMeta`, `UserData`, the section `ctree.record`), the trace of a tree on the netlist (`trace.rs`), the plain gates a clock passes (`lead.rs`), adoption (`adopt.rs`), the transaction hook (`hook.rs`, `Extension::absorb`), removal (`remove.rs`), the report (`report.rs`) and the user data (`user.rs`). The commands `cts.*` are in `sc-app` (`cts/`). Every clock tree stage (builders, refinement, hold repair, the timer's wire model, routing, the GUI) reads the record through `ClockTreeRecord` and `Tree` only.

- Depends on `craft-api`, `craft-core`, `craft-db`, `craft-kernel`, `serde` and `postcard` (the body encoding, exact version as in `craft-db`). No dependency on the timer or any engine; the clock sources come from the caller (`ClockSource`).
- Codes use the prefix `CTR`, in `CODES`: `CTR00xx` adoption (`CTR0003` a loop, `CTR0007` a trace that gives no tree, `CTR0008` trees that meet, `CTR0009` a clock on an output port, `CTR0010` every clock on one), `CTR01xx` the reasons a record is dropped (`CTR0101` an edit the hook cannot follow, `CTR0102` placement, `CTR0103` compaction, `CTR0104` no library set, `CTR0105` a kernel limit, `CTR0106` a trace that gives no tree; one `DropReason` each), `CTR02xx` removal, `CTR03xx` user data and the report.
- Design page: `design/cts/tree-building.md` (section "The clock tree record").
- Test: `./dev cargo nextest run -p sc-ctree`.

## Invariants

- A tree is stored as columns in breadth-first order from its root, the children of a node sorted by object (pins by ID, then ports by ID, then Steiner points by place), so the children of a node are one range and the bytes are canonical. `Tree::new` is the one constructor; it sorts and checks. The loader rebuilds every tree with it and refuses stored bytes that differ.
- Trees are sorted by root (pins before ports, by ID). The index (object to node, net to driver node) is built with the record and is the only way to look a node up; a lookup is a binary search.
- A node names design rows by ID. Every read of the design checks the range first (`netlist.rs`), so a crafted record never panics; the loader never allocates by a count from the file beyond what postcard bounds.
- A leaf (gate, sink) drives no net; only a repeater is owned; a Steiner point and only it has no object.
- The hook (`hook.rs`) runs inside `Txn::commit`. It finds the touched trees from the operations by the index and traces each again in parallel. It never scans the design for an edit, except for a repeater of a tree put on a net that was there before and no tree drove, and for the role of a plain gate (both documented there). A bulk transaction reads the pin table once. An edit it cannot express drops the trees with `CTR0101` and keeps the user data.
- A plain gate is a `Gate` only where it leads to a clock pin, by the rule of the timer (decision D15, `lead.rs`, `Master::is_clock_pin`, `Master::clock_goes_to`); else its input is a `Sink` and no tree is below. `trace` gives every plain gate as a gate and its caller settles them (`end_at_data` in adoption, `Roles::settle` in the hook). A gate whose output is the source of a clock stays a gate. A change of `keep_gate_paths` in `sc-timing` changes `lead.rs` with it.
- The hook keeps the role of a plain gate that stays with its output on its net. Else it reads the nets behind it with the pin table of the design (`Roles::ask`), and an edit that makes a data gate lead to a clock pin, or the reverse, drops the trees with `CTR0101`. Limit: registers that no tree reached before the edit, behind a cell newly connected to a data gate, are not found.
- Adoption and the hook share `trace.rs`; a new classification of a load goes there, never into one caller.
- Parallel work goes through `craft_kernel::try_map` over trees; results are placed by tree order, so the record is the same at any thread count (`adopt_is_the_same_at_any_thread_count`).
- `cts.remove` deletes the route segments and vias of the nets it deletes (`Txn::delete_nets` refuses a net with routing, `DB0040`).
- The hook maps I/O pin edits to their port: a port node sits at its first live I/O pin.
- A clock on an output port starts no tree: the port is a load of its net, and a tree from it would treat the net's driver as a sink and move it.
- `kept_inverters` (`adopt.rs`) names the inverters a rebuild keeps for the clock sense of their sinks; `adopt_stopping_at` makes each a gate, whose output is the root of a tree below. The hook needs no list of them: the roots of the record make them gates in its trace.
- `Master::repeater` (in `craft-db`) is the one buffer and inverter rule of this crate.

## Recurring mistakes

- A change of the meaning of a stored field changes the section doc of `CTREE` and the design page in place (the checkpoint format stays at its version until the first release candidate).
- `cts.remove` must give back the netlist before the tree: the property test `remove_restores_the_netlist_before_the_tree` also checks that the hook equals a fresh adoption after every edit.
