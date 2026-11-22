# sc-drc

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the design rules of routed shapes: the rules per layer and the rule queries (`rules.rs`: `Tech`, extension point E7), the shapes with owner and class and the scope of a check (`shape.rs`), the shapes of a design (`extract.rs`), the exact union of touching rectangles (`poly.rs`), the polygons, the region index and edits (`engine.rs`, `index.rs`), the checks of a region (`check.rs`, `lef58.rs`), the windows of a full check (`partition.rs`), the shape store and the check by tiles (`store.rs`; besides the check, the store gives a router a local engine of whole polygons around a rectangle `Store::local_engine`, the polygon anchors `visit_anchors` and the shapes meeting a rectangle `shapes_in`), the violations (`violation.rs`), the codes (`codes.rs`) and the antenna check (`antenna/`: `tech.rs` the rules per layer and oxide model, `union.rs` the exact area and perimeter of a union and the touching pairs, `net.rs` the check of one net, `mod.rs` the gathering by net and the parallel check). The commands `route.check` and `route.antenna_check` are in `sc-app`; `cargo xtask bench drc-compare` compares it with the reference checker.

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-kernel` and `rstar`. No engine, no timer, no floorplan: supply connections come in as a function of the caller. `sc-floorplan` depends on this crate (the short check of `floorplan.pdn_check` runs `check_tiled` over the special shapes), so a change of the short rule changes that check. `Engine::check_shorts`, `Store::shorts_only` and `check_tiled_shorts` run the short rule alone (the shorts of the full check, `the_short_only_check_is_the_shorts_of_the_full_check`), and `extract::shapes_where` keeps only the shapes a caller accepts, in the task that makes them.
- Codes use the prefix `DRC`, in `CODES`: `DRC0001` to `DRC0020` one code per rule kind (`DRC0020` is the one rule that reads the route segments of the design, `right_way.rs`, not the shapes), `DRC0090` the report note, `DRC0201` to `DRC0206` the antenna ratios over a limit, `DRC0210` to `DRC0217` and `DRC0290` the antenna notes and the thickness warning, `DRC0101` to `DRC0106` the rules and shapes read.
- Design pages: `design/routing/rule-checker.md`, `design/routing/antenna-check.md`.
- Test: `nix develop -c cargo nextest run -p sc-drc`.

## Invariants

- There is one implementation of every rule. The router reads `Tech` queries and `Engine::check_region`; it never copies a rule.
- A new rule adds a field to `LayerTech`, fills it in `Tech::new`, adds its check in `check.rs` or `lef58.rs`, a `Rule` and a code, and a hand-made layout with its fixed version in `tests/it/rules.rs` (a clause of a `LEF58` rule: `tests/it/lef58.rs`) that asserts the rectangle. A stored rule without a check gives `DRC0101`.
- Every violation has one owning point (see `check.rs`), so regions that tile the layout report it once, whatever the windows. The list does not depend on the threads or the windows (`the_check_is_the_same_at_any_thread_count_and_window_set`).
- `Engine::check_local` is the check of a local engine of whole polygons (the repair's clips): the shape rules of every polygon that meets the region count where the violation lies, not at the anchor, because a polygon that reaches far beyond the region has its anchor outside it (`a_local_check_counts_a_hole_where_it_lies_and_not_where_the_polygon_is_anchored`). It is not for tiles of a full check, which keep one owning point.
- Work is split by cost: windows by `partition.rs`, polygon tasks by shape count (`balanced`), never by count of runs or by area. The serial parts are named in the module docs; a new one that grows with the design is a bug.
- A full check of a design runs by tiles (`check_tiled`), never on one engine of every shape: the store holds the shapes and polygon numbers, each window builds a local engine of whole polygons within the halo and keeps the violations it owns. A query of the local engine beyond the region it was built for is recorded (`Engine::escaped`) and the window is built again with it, so the result does not depend on the halo. `the_tiled_check_equals_the_check_of_one_engine_at_any_thread_count` and `a_violation_on_a_window_edge_counts_once` compare it with one engine.
- `Store::edit_rects` (remove and add shapes, for the router) makes again the polygons it touches and no others, serial and sized by them; the polygon of a shape stays its least live shape (`the_polygons_of_an_edited_store_are_those_of_a_new_build`), and the rectangles it returns cover every violation it changes (`the_rectangles_of_an_edit_cover_every_violation_it_changes`). `Store::rebuild` numbers the live shapes again.
- An edit rebuilds the polygons it touches and no others; `an_edit_and_a_region_check_equal_a_new_build` compares it with a new build.
- A polygon is exact up to `poly::MAX_CELLS`; beyond it `DRC0102` and its rectangles.
- The measures follow the reference checker so that markers compare by rectangle: an edge is read by start and end in the true-edge condition, the rectangle of a touching short is one unit wider.

- The antenna check is per net with a dense local index; a union of rectangles is measured by `antenna::union::measure`, never by `poly.rs` (its grid is quadratic in the rectangles of a long net). Nets are cut into tasks by cost (`Nets::cost`), joined in task order; tests in `tests/it/antenna.rs` assert exact ratios and `the_check_is_the_same_at_any_thread_count`.

## Recurring mistakes

- Reference differences along a band at its worker boxes are its own: its polygons are cut there. Change `GCELLGRID` in the DEF and see them move before calling them ours.
- A bench against the reference must state the supply connections of the file (`SPECIALNETS`): a pin without its supply net changes the maximal rectangles of the rail.
