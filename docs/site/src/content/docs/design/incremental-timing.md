---
title: Incremental timing
---

## Decision

A timer follows the epochs of its database. After an edit it marks what changed and computes again only what a reader needs, and every value it gives is bit for bit the value of a full update of the same design. The scheme is the timer's own formulation, written for this code: no held source describes it (see "Evidence").

### What changed: the change log

`Db::changes_since(epoch)` is the union of the dirty sets (`Dirty`) of every epoch published after `epoch`: commits, undo and redo, sorted and deduplicated. It is `None` when the log does not reach back that far. The log keeps the last `CHANGE_LOG_LEN` epochs, and at most as many as the undo limit (`Db::set_undo_limit`); compaction (which renumbers the rows and changes the generation), a step boundary (`start_step`) and loading a checkpoint start it again, and an epoch the database has not published is not in it. `CHANGE_LOG_LEN` is the undo limit's default, no bound, so the log keeps what the journal keeps; its measurement from an edit trace is #204. `Db::id` is a number no other database of the process has, so a timer can tell its own database from a reloaded one.

### Sync: rebuild or local update

`Timer::from_db(db, ..)` builds a timer bound to `db` at its current epoch. `Timer::sync(db, job)` reads the changes since that epoch and classifies them (`incr::dirty::classify`):

- **Rebuild.** The timer is built again from the snapshot (graph, constraint resolution, wire model; the values are then stale and the next read runs a full update) when it is bound to no database or to another one, when the log returns `None`, when the library set or the constraints changed, or when the flat netlist changed: an instance, pin, net or port added, removed or connected otherwise, a net tied to a constant, or a master changed to one of another shape. Topology edits such as a buffer insertion are rebuilds; updating the graph in place is #204.
- **Local update.** Otherwise the netlist source reads the new design in place, and the timer patches what the change touches:
  - a resize to a library cell of the same shape (`same_shape`: the same pins by name and direction, the same arcs in the same order with the same pins, kind, unateness and condition, the same sequential kind, clock and next state, which `all_registers -clock_pins` and `-data_pins` read; then the graph, the clock network, the endpoints and the resolved constraints are the same) points the arc models of the instance at the new cell and its pin records at the new cell;
  - the nets on the pins of a changed instance (taken from the pin-to-net map of the design, so a net without a driver or tied to a constant, which has no arc, is found too), the changed nets, every net under a bulk placement change (`all_placement`) and the nets of the top ports under a floorplan change (an I/O pin may have moved) get their load and, with `timing.wire = steiner`, their wire model (Steiner tree, RC tree, pi model and Elmore delays) computed again;
  - the pins of the changed instances and the driver and sinks of each such net are marked, except on a net of the ideal clock network, whose pins have the ideal clock arrival whatever the net; the endpoints of a resized instance are marked for their check.

The sync charges the job one unit per marked vertex and net and computes no value. `IncrStats` counts the rebuilds by reason (`rebuilds_no_log`, `rebuilds_library`, `rebuilds_constraints`, `rebuilds_topology`).

`Timer::locations_changed()` marks every net as a bulk placement change does (load, wire model, driver and sinks), without reading a new design. It is for a source that is not the netlist and whose pin locations changed, such as placement moving cells before it commits them. After an error (an unplaced pin under `timing.wire = steiner`, `TIM0401`; a check below; a spent job) every reader returns the error until the next sync, which builds again.

### The dirty frontier and lazy reads

The marked vertices are the dirty frontier. Vertex IDs follow the levels, so the frontier is an ordered set of vertex IDs and a level is a range of it. The readers propagate from it only as far as they need:

- `arrival` and `slew` of a vertex run the forward propagation up to the level of the vertex;
- `required` and `slack` of a vertex run the forward propagation to the end, compute the checks of the marked endpoints again, and run the backward propagation from the highest level down to the level of the vertex;
- every other reader (`wns_tns`, `summary`, paths, `values`, `tags`, `notes`, `update`) runs everything to the end and then makes the notes again, so the arrays, the tags and the notes it gives are all of the current epoch.

A level's work is charged to the job before it leaves the frontier, so a spent budget (`KRN0002`) or a cancelled job (`KRN0003`) loses no pending work: the next update starts at that level. A full update marks the state stale until it ends, so an error inside it leaves a state that the next read builds again.

**Forward.** The frontier vertices of the lowest level are computed in parallel with `for_chunks_mut` in chunks of `timing.grain`, by the function the full pass uses (`prop::fwd::eval`), and written at the barrier of the level in vertex order. A vertex whose arrivals and slews are not equal to the old ones bit for bit marks the targets of its fan-out arcs (all but checks) and, if it is an endpoint, its check. An arc delay that changed marks the start of the arc for the backward propagation. The job is charged once per level with the number of vertices computed.

**Endpoints.** The required times that the checks give (`checks::flop::required_at`) are computed again for the marked endpoints; a row that changed marks the endpoint for the backward propagation.

**Backward.** The frontier vertices of the highest level are computed in parallel: each slot starts from its check row, then merges its fan-out in arc order, by the function the full pass uses (`prop::bwd::fanout_required`). A vertex whose required times changed marks the starts of the arcs that carry required times into it.

**Early stop.** A computed vertex whose values equal the old ones bit for bit marks nothing, so the update ends where the change dies out. `IncrStats::stopped` counts these vertices.

### Why the values are bit for bit those of a full update

- **Single writer.** Each vertex, each endpoint row and each net model has one writer, at the barrier of its level, in vertex order. A level reads only lower levels (forward) or higher ones (backward), so the order of work in a level does not matter and the thread count does not either.
- **Same function, same inputs, same order.** A vertex is computed by the code of the full pass from the same arrays: its fan-in in arc order, its slots in tag ID order, its loads summed in sink order (`timer::net_load`), its wire model built by the same function (`prop::wire::rebuild_nets`). The float operations and their order are those of the full pass, so the result is equal bit for bit, signed zeros included.
- **A vertex is computed again whenever an input changed.** Its inputs are the values of its fan-in vertices (marked by their change), the arc models and pin records of its cell (marked by the resize), the loads and wire model of its nets (marked by the net), and nothing else. The comparison against the old values is on bits, so no change is lost to a tolerance.
- **Tags.** Tag IDs are given at the barrier of the first level in which a tag appears, sorted (see [Timing graph](/design/timing-graph/)). A local update keeps the slots of every vertex where they are: when a computed vertex has other tags than before, the slots of the whole array would move and the IDs might change, so the timer runs a full update of the values instead (`IncrStats::tag_changes`). With the same tags at every vertex, the first level of each tag is the same and so are its ID and every slot. The notes are made again from what each vertex found, in vertex order, as the full update makes them.

### The check: `timing.check_full`

`timing.check_full` (default `false`, `proposed`, not semantic; not measured: a debug switch) makes each sync with a local update run to the end at once and then builds a fresh timer of the same snapshot and runs a full update. The first value that differs (a tag, then for each vertex in order its tags, arrivals, required times and slews, then the notes) is `TIM0601` (error), naming the vertex, the tag, the analysis kind and the edge with both values. If every value agrees, the first cache entry that differs (for each arc its model and its delays, then for each net its load and its wire model) is `TIM0602` (error), naming the arc or the net with both entries: an entry an edit should have dropped was kept, which is the completeness of the cache keys.

## Evidence

**Sources.** No held text describes this scheme, so none is cited for it. Related work, not held, not read for this code and not used as a source: the incremental update of OpenTimer v2 (T.-W. Huang et al., IEEE TCAD 2021) and the incremental timing contest TAU 2015 (J. Hu, G. Schaeffer, V. Garg, "TAU 2015 contest on incremental timing analysis", ICCAD 2015, doi 10.1109/iccad.2015.7372664).
**Crates** (checked on 2026-10-28): `salsa` 0.28.5 (Apache-2.0 OR MIT) memoises queries by their inputs; a query per vertex would cost a map lookup and a dependency record per vertex and would not keep the level arrays and their single writers. `adapton` 0.3.31 is MPL-2.0. Neither is used.

**Tests** (`tests/incremental.rs`, `src/incr/tests.rs`, `sc-db` `db::tests`; sky130 cells, fixed seeds):

- `incremental_equals_full`: proptest, 8 cases of 30 random edits on a 2000-cell placed design with I/O pins (resizes within the cell family, moves in any of the eight orientations, connections and disconnections of gate inputs, I/O pin moves, new input delays), with and without wires, in estimate and correlate mode. After each edit one lazy query (an arrival or a slack) leaves the rest of the frontier pending for the next sync; after every fifth edit and the last, the query equals that of a fresh timer, and so do every stored value, the tags, the notes, the summary and 40 paths with their text; at the end every value through the readers does. It takes about 5 s. `incremental_equals_full_long` (ignored; `--run-ignored`) is the same with 64 cases of 50 edits on 5000 cells, compared after every edit, in about 4 minutes. The footprint classes of these cells have one member each, so the resizes stay in the cell family.
- `incremental_bit_identical_1_8_16_on_20k`: 30 local edits on the 20 000-cell design of the determinism tests give the same values at 1, 8 and 16 threads, equal to a fresh timer.
- `undo_redo_equals_full`, `compaction_forces_rebuild`, `constraint_change_rebuilds_resolution` (a new input delay of 400 ps in place of 100 ps moves the arrival of the port by exactly 300 ps), `resume_equals_continuous` (a checkpoint written and read back in the middle of the edits; the reloaded database is another one, so the first sync builds again), `queries_propagate_only_as_far_as_they_need`, `check_full_agrees_over_random_edits` (40 edits with `timing.check_full` on), `a_spent_budget_loses_no_pending_work`, `stored_values_after_a_lazy_read_are_of_the_new_epoch`, `locations_changed_equals_a_fresh_timer` (ten cells moved in a source that wraps the netlist), `a_resize_on_a_floating_net_computes_its_load_again`, `a_full_update_stopped_by_the_budget_leaves_the_timer_stale`, `the_clock_and_the_next_state_of_a_register_are_part_of_its_shape`, the `check_full` tests of `TIM0601` and `TIM0602` with a delay corrupted by a test hook, and `changes_since_none_after_trim` with four more `changes_since` tests in `sc-db`.
- Early stop: on the 5000-cell design with no wire model in estimate mode, the resize of the timed gate with the smallest cones costs 21 work units (sync and update) against 29 480 for a full update, 0.07 percent; the test asserts under 5 percent (`early_stop_limits_work`). A move of the gate with the largest fan-out cone, which changes no value without wires, computes only the marked vertices, all equal (`a_change_that_changes_nothing_stops_at_once`). One manual wall-clock run on 16 threads: 0.15 to 0.2 ms for the sync and update of that resize against 4 to 7 ms for a full update. Tests count work units, never time.
- Mutations: a sync that does nothing fails 12 of the 13 tests (all but the one that only asks a correct update to pass `timing.check_full`); not storing the new load of a net fails `check_full_agrees_over_random_edits` with `TIM0602`; marking the fan-out of a vertex that did not change fails `a_change_that_changes_nothing_stops_at_once`; keeping the old arc models of a resized cell fails 5 of the 8 short tests of `tests/incremental.rs`; a change log that forgets to move its floor fails `changes_since_none_after_trim`. Before their fixes: taking the vertices of a level off the frontier before charging the job failed `a_spent_budget_loses_no_pending_work`; a full update that left the state fresh after an error panicked in `a_full_update_stopped_by_the_budget_leaves_the_timer_stale`; `values()` without bringing the values up to date failed `stored_values_after_a_lazy_read_are_of_the_new_epoch`; the nets of a vertex taken from its arcs failed `a_resize_on_a_floating_net_computes_its_load_again` with `TIM0602`; a shape without the clock and the next state failed `the_clock_and_the_next_state_of_a_register_are_part_of_its_shape`.

## Revisit when

- the edit trace of an optimisation loop shows how far back readers ask (then `CHANGE_LOG_LEN` gets a measured bound) or that topology edits are frequent enough to update the graph in place (#204);
- the notes, which are made again over all vertices after each full read, show up in a profile of small updates;
- tags change during local updates often enough (`IncrStats::tag_changes`) that moving the slots in place pays;
- a floorplan edit that moves one I/O pin marks the nets of all top ports and shows up in a profile.
