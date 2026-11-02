---
title: Legalisation
---

## Decision

`sc_place::lg::legalize` moves the movable cells onto sites of the rows with no overlap, by Abacus [@abacus08] (page numbers below are those of the proceedings). The command `place.legalize` runs it on the committed placement and commits the result in one transaction. The step is serial, so the result depends only on the input: no thread count, no float sum across tasks.

**Why Abacus.** It is a greedy legaliser like Tetris, but it re-places the cells already in a row when a cell joins, which the paper measures at about 30 % less movement than Tetris for 7 % more total placement time [@abacus08, abstract, p. 51 section 6.1, pp. 51-52 section 6.3]. It keeps the order of the cells in a row [@abacus08, p. 48, section 1.2]. It needs only arrays and the row segments the model already has.

**The row (PlaceRow).** The cells of a segment are sorted by their global x. Their positions minimise the weighted squared movement [@abacus08, p. 49, Eq. 1] with no overlap (Eq. 2). Cells that abut form a cluster; a cluster with total weight `e`, total width `w` and `q = sum e(i) (x'(i) - width of the cells before i)` sits at `q / e` (Eqs. 3 to 5, Table 2). A cell is added to the last cluster when it overlaps it, otherwise it starts a new one; a cluster is limited to the segment ends and merged into its predecessor while they overlap [@abacus08, p. 50, Table 3, Algorithm 2 lines 22 to 41]. All weights are 1 ([@abacus08, p. 49, Table 1] lists one, the area and the pin count as examples).

Where the code goes beyond the listing:

- The listing does not limit a new cluster to the row (lines 3 to 8); here every cluster is placed by the same rule, so a cell whose global x is beyond a segment end lands inside the segment (`clusters_are_clamped_to_the_segment_ends`).
- The paper has no site grid. A cell takes whole sites (its width rounded up), and the cluster position is rounded to the nearest site, a tie going right. Both ends of the allowed range are on a site and the cost is symmetric around the optimum, so the nearest site is the best site for that cluster. The result is optimal for Eq. 1 with the clusters on the site grid, not over all site positions of all cells.
- A trial for one cell does not recompute the row (Algorithm 1 line 6 calls PlaceRow for the whole row). Adding a cell at the end changes only the last clusters, so a trial merges the new cell with the tail of the cluster stack and leaves the stack alone. The position is the one PlaceRow gives.

**The driver (Algorithm 1 [@abacus08, p. 48]).** Cells are taken in increasing order of x, with the object index as the tie break (line 1). The paper notes that both directions can be tried and differ by about 0.5 % in total movement [@abacus08, p. 49]; one direction is used. For each cell the rows are tried from the one nearest in y, then upward, then downward; for each row the lower bound of the cost is the vertical movement alone, and a direction stops when the bound is not below the best cost found ([@abacus08, p. 49]: "if the lower bound exceeds the minimal cost of an already found legal position, then the movement in this direction can be stopped"; an equal bound cannot improve and the first of equal costs is kept). The cost of a trial is the squared Euclidean movement of the cell itself, `dx^2 + dy^2` ([@abacus08, p. 48] gives the movement of the cell as the example of the cost on line 7; the square is the form of Eq. 1 and gives the bound its order). The paper does not say how to search the segments inside a row position; they are tried from the one nearest in x outward on both sides, with the same bound plus the horizontal distance to the segment. The best segment gets the cell for good (lines 11 and 12). The paper's experiments measure Euclidean movement [@abacus08, p. 51, section 6]; the metrics `place.lg.disp.mean` and `place.lg.disp.max` are that distance in DBU, over the cells the run placed.

**Segments.** The rows are cut at fixed objects and hard blockages by the model (the subrows of [@abacus08, p. 48, section 2]). They are cut again at multi-row objects that stay and, in the incremental scope, at the cells that stay. A segment starts and ends on a site. The cut needs segments that are disjoint within a row position, so rows that overlap, or rows less than one row height apart in y that share x, are `PLC0603` (naming both by y and x range) before any work.

**Orientation and height.** A placed cell takes the orientation of its row (`N` or `FS`), so `PLC0105` cannot be left behind. Whether a movable object is a cell or a tall object is decided from its master in the north orientation, because a cell is turned to its row: a master taller than a row is a tall object, any other is a cell, whatever orientation the snapshot has. An 8 by 4 cell that is placed east (4 by 8 there, "multi-row" in the model) is a cell and is turned north. A 4 by 8 object placed east (8 by 4 there) is a tall object, and east is not the orientation of any row, so it is `PLC0602`.

**Scopes.** `all` places every movable cell that is not taller than a row. `illegal` is the incremental use that the paper names ([@abacus08, p. 47], "after changing a placed circuit"): the cells that `check` does not report stay and are obstacles; every cell it reports is placed, both cells of an overlapping pair included (`violating_objects` in `check.rs` gives the objects of the violations). If the overlap search stops at its pair cap, which pairs overlap is unknown and every movable cell is placed. The paper has no incremental mode; this is ours.

**Multi-row objects.** A movable object taller than a row that already passes the rules of the checker (rows and a site, no overlap with fixed objects, blockages or another such object) is an obstacle like a fixed one and is not moved. Any other is `PLC0602`. A cell that fits no segment, because it is wider than every segment or the space that is left is smaller than it, is `PLC0601`; the message names the cell and its width.

**Result check.** `legalize` runs `check` on its result and returns `PLC0604` instead of a placement that is not legal, so `place.legalize` never commits one or provides `legal` for it. With rows that pass `PLC0603` this cannot happen; `a_result_that_is_not_legal_is_plc0604` tests the check on a forced placement.

**Work and cancellation.** `Job::charge` is called every `LG_CHARGE_BATCH` (4096) cells and once for the rest, and the same call checks for cancellation. The constant sets only the granularity of the charge; it does not change the result. `work_is_charged_in_batches` pins it: a refused charge has already added its units, so with 5000 cells a budget of 100 leaves 4096 units charged (one batch), with 4095 cells 4095, and with 10000 cells a budget of two batches leaves 10000. A failed or cancelled run commits nothing.

**The command.** `place.legalize` has a required `scope` (`all` or `illegal`) and no knobs. It requires `library`, `netlist`, `floorplan` and `placed`, provides `legal` and invalidates `parasitics`. It is undoable and cancellable. It commits `Placed` for every movable instance. Its metrics are `place.lg.disp.mean`, `place.lg.disp.max` and `place.hpwl.dbu`.

**Crate choice.** No crate is used: the step is arithmetic on arrays and a few hundred lines. The positions and costs are integers (`i64`, `i128` for `q`, `u128` for squared distances); only the reported distances are floats, summed in object order.

**Provenance of the code.** The code is written from the paper. No code of another placer was read for it.

## Evidence

- `abacus_hand_example`: four cells in one row with the clusters worked out by hand from Eqs. 3 to 5 (`q` and `e` per step in the test); positions 3, 7, 9 and 13, movements 2, 0, 1 and 2. Rounding the cluster position down instead of to the nearest site fails it.
- `cluster_merge_moves_left`: two cells at the same x; the first moves left after the second joins, which Tetris would not do.
- `clusters_are_clamped_to_the_segment_ends`, `segment_split_by_macro`, `nearest_row_is_chosen_and_full_rows_are_skipped` and `a_farther_row_wins_when_the_nearest_row_is_far_in_x` cover the limits, the cut by a fixed block, and the row search order and its stopping rule. Skipping the placement of a new cluster fails five tests; a stopping rule that stops at four times the bound fails `segment_split_by_macro`.
- `orientation_follows_row`, `height_is_decided_from_the_row_orientation`, `overlapping_or_unstacked_rows_are_plc0603`, `a_result_that_is_not_legal_is_plc0604`, `illegal_scope_keeps_cells_that_pass_check`, `illegal_scope_moves_cells_that_are_off_the_row_and_the_legal_cells_they_overlap`, `legal_multi_row_is_obstacle`, `unlegalised_multi_row_is_plc0602`, `cell_fits_no_segment_is_plc0601` (a cell wider than the row, and a row that is full) and `wide_cells_take_whole_sites` cover the rest. `work_is_charged_in_batches` pins the batch size (see above).
- `result_passes_checker`: 64 cases with a fixed seed, each a random design with site pitch 2 to 4, rows that start at an odd x and alternate `N` and `FS`, up to three fixed blocks (one or two rows tall) at any x, up to 16 cells at random places and in some cases a legal tall movable object; legalised in both scopes; `check` reports nothing and a second run gives the same bits.
- In `sc-app`: `legalize_contract` (contract, parameter errors, the tiny design becomes legal, a second run in the incremental scope places nothing), `budget_spent_after_the_first_batch_leaves_epoch`, `overlapping_rows_are_plc0603_and_leave_epoch`, `cancel_leaves_epoch`, `failed_run_leaves_epoch` and `undo_restores_columns`.
- `the_row_stop_bound_is_the_vertical_distance_squared` is the test that catches a stop bound four times too large (the mutation also fails `segment_split_by_macro`). `violating_objects_marks_every_movable_cell_at_the_pair_cap` pins the pair-cap branch of the incremental scope: a legal cell is marked at a cap of 2 and not at a cap of 3 with three overlapping pairs; removing the loop that marks the cells fails it.

## What would change it

- Both sort directions with the better kept [@abacus08, p. 49], or weights by area or pin count [@abacus08, p. 49, Table 1], if a measurement on the benchmark designs shows the movement or the wirelength gain.
- A quadratic cost for the whole row instead of the cell alone, if the choice of segment turns out poor.
- Legalisation of multi-row objects, which is `PLC0602` here.
