---
title: DRC markers
---

## Decision

The DRC panel shows the violations of the rule checker ([the rule checker](/design/routing/rule-checker/)) of a served view: the counts by rule kind and by layer, a list of markers with filters, the markers on the canvas, a group in Layers and the picked marker in Properties. The panel has no check of its own. Every number is the answer of `route.check`, of `design.find` and `design.object` with the kind `marker`, or a tile of the rule check layer, so the viewer shows what the command line gives for the same content id and scope.

**A check is a job of the view.** The check of a design of millions of cells takes seconds to minutes, so a served view runs it as a job, on the same state machine as the timer (`sc-server::job`, see [the view server](/design/tools-and-ui/view-server/)): one job per scope (`drc:routed`, `drc:wiring`, `drc:all`), built once per content id on a thread of its own, with its state (not run, running with its step, ready with its build, version, run time and markers, failed, unavailable), cancel and rerun on `job/{key}/{state,cancel,rerun}`. A rerun starts the check again after a failure or a cancel; of a ready check it is a no-op that answers `ready`, because the content of a view never changes and neither can its check, and Run DRC on a ready scope shows that result. `route.check` is served on the job (`Serving::Job`): the command names the job of its scope from its parameters (`Command::served_job`), the first request starts it and is answered with the state, and once it is ready the command reads the violations of the job instead of checking again, so its output is that of a session. A served `route.check` with `require` `clean` answers its output as `report` does: the errors of the rule kinds are diagnostics of a step, which a served command has not (the session fails the step on them). The model of a job is the canonical list of violations and its indexes (`sc_app::served_drc::DrcModel`); it lives with the view.

**Markers are objects.** The violations of a check are the third source of `design.find`, the kind `marker` (see [design queries](/design/tools-and-ui/design-queries/)): `under` names the check, a marker is `marker:<scope>/<n>`, the order is that of the check (with a box, by bin and then by marker), and the filters are parameters (`rule`, one rule kind or a list, `layer`, `owner`, `within`). A marker is in a box when the centre of its rectangle is (half-open, the upper edges outside): the one definition of the bins, so the filter of a bin lists the markers the bin counts. The owners of a marker come as a list of objects (kind, reference, name), never joined into a text. The list of the panel, its count, the count of the markers in view, the place of a picked marker in the list (`count` with `after`) and the owner field (a fuzzy search of nets and instances, then the `owner` filter) are requests of the one engine. The SDC filter grammar is not needed for these filters: they are structured parameters; a grammar would be one more way to name the same filters.

**Indexes.** The model is made once per check, in parallel in units of 4096 markers that join in unit order, so it does not depend on the thread count:

- the markers of each rule kind, ascending. The list is sorted by layer first, so the markers of a layer are one range, and a filter by rule and layer is a slice of the list of the rule and its count two binary searches;
- the markers of each owner (a net, or the instance of a pin without a net or of an obstruction), sorted by owner and marker;
- an item grid of the rectangles (`sc_app::grid::ItemGrid`, the grid the clock tree layer uses for its nodes, generalised: an item has a point and a reach, and a query reads the cells it overlaps widened by eight cells and the few long items);
- the bins of the density raster: each with the count of each rule kind and its markers, ascending (a marker in the bin of the centre of its rectangle).

A query resumes after its cursor and never collects its source (`DrcModel::page`, `count`): a page by rule and layer, or of the whole check, is a slice of an index read from the cursor, so it costs the page; a count by rule and layer is two binary searches per rule kind; a count of a box with rule kinds only is the totals of the bins inside it and the markers of the bins it cuts; an owner alone counts the length of its entries. A filter that has to be tested on each marker (an owner with a rule or a layer, a box with a layer or an owner, the bins a box cuts) looks at no more markers than the work budget of the request (`work`, bounded by the server's `max_work`, the walk bound of `design.find`); past it the answer has `cut`, a page ends at the last marker looked at (its cursor resumes there) and a count is a lower bound. Tests count the markers each request looks at. Memory: the violations (48 bytes each), three `u32` per marker for the rule lists, the grid and the bins, two to four per owner entry and one entry per non-empty bin.

**Measured and required values.** `sc_drc::Violation` carries the value the check compared and the value the rule requires (`Measure`, whole DBU, DBU squared for an area), for the rule kinds that compare one number with a limit; the label of the canvas and the Properties dock show them in µm (`0.118 < 0.140`, "Spacing 0.118 of 0.140 µm required"). A rule kind with no number shows no values.

**The rule check layer.** The markers on the canvas are two groups of the tile route, made on request from the model of the job: `drc-<scope>-<build>` has the markers that touch a tile (thinned by a hash of their number to 60 000 a tile), `drcbin-<scope>-<build>` the bins that touch it with their counts per rule kind. The format is `sc_tiles::drc` (columns, zstd with a checksum, like the other tiles; a rule kind is its number in `sc_drc::Rule::ALL`, checked against the list of the tile format by a test). The name carries the scope and the build, so a rerun or another scope is another name and a name never stands for two contents. The viewer fetches, caches and plans the groups as it does the clock tree layer: `tiles::Core` holds the groups built on request by name (`set_lazy`), a change of name drops the blobs and their GPU copies. The GPU draws them with one more pipeline (`vs_drc`): a marker is one instance drawn at least 10 points across about its centre, with an outline, a faint fill and a cross in the hue of its rule, so a marker of 0.02 µm stays visible at any zoom; a bin is one instance in the alert hue with an alpha of 0.08 + 0.85 × count / largest. The hues, the rule kinds that are off (a bit each) and the largest bin are uniforms of a frame, never a new upload.

**Bins.** Below 2 points per µm the layer is the bins: the viewer then asks no marker at all. A bin is a fixed square of 40 µm, and a marker is in the bin of the centre of its rectangle; the size is fixed, not a knob, so a bin is the same object at every level, and a click on it filters the list to its markers: the filter is the box of the bin, which holds exactly the markers whose centre is in it (a test checks the count of the filter against the count of every bin). The bin under the pointer is outlined in the selection style and has a card with its place and its markers by rule kind. The legend "Markers per bin 1 to max" takes the largest count over the loaded bin tiles of the level drawn, not only those in view, so the colours do not change while the view pans within a level.

**Hues.** The six hues of the rule check of `view_style::overlay_tokens` are families of rule kinds, so the 19 rule kinds have one of six hues and the list always shows the name:

| Family | Rule kinds |
| --- | --- |
| Short | `short`, `cut_short` |
| Spacing | `metal_spacing`, `ns_metal`, `corner_spacing` |
| End of line | `eol_spacing`, `lef58_eol`, `eol_keepout` |
| Width and area | `min_width`, `min_area`, `min_enclosed_area`, `min_step`, `off_grid`, `rect_only` |
| Cut | `cut_spacing`, `cut_class_spacing`, `minimum_cut` |
| Enclosure | `enclosure`, `cut_class_enclosure` |

The hues are held apart by 0.04 in OKLab [@oklab] for normal vision, protanopia and deuteranopia [@machado-cvd-2009], with a contrast of at least 3 on the canvas of both schemes, and the short family stays red in both themes; tests check it.

**Viewer.** The model of the panel (`drc::Drc`) decides what to ask and takes the answers; an ask names the content id, the scope and the build, and an answer for another one is dropped; a new build clears what was loaded. The panel is composed from the kit: the header with the state chip, the segmented Scope control and the kit's bordered button with the play icon (`kit::controls::button`, also Zoom to marker with the fit icon, Select owners, Next 50 and the HUD's Previous and Next; Previous of the pager is a ghost text button); the tables By rule and By layer, the list and the owners are tables of the kit; the Properties rows are the key and value table with a swatch and a value out of its limit in the alert colour. The Properties title says "k of N" only for a marker of the list on screen (its place is asked when the marker matches the filters); a marker picked on the canvas outside them says its number, "#n". The HUD steps through all the markers in view in the order of a box, a page of 200 at a time with a cursor, Next after the last going back to the first; the count in view and the steps leave out the rule kinds switched off in Layers. The last thing selected (a node of the clock tree, a marker or an object of the canvas) owns the Properties dock and the selection text of the status bar: each selection takes a number that grows (`slot::next_selection`) and the highest owns them. The requests of the clock tree and of the rule check panels go through one slot type (`slot::Slot`: one on its way at a time, a growing pause after a failure).

**Serial parts.** The check is that of `route.check` (its windows run in parallel, see the rule checker). The join of the per-unit lists of the indexes and of the bins and the walk over the bin columns of a tile are copies or reads in proportion to their output, not passes over the design.

## Evidence

Input of the measurements: the routed Ibex of the flow (`ibex-routed-cur.sckpt`, die 529 × 530 µm, 1 580 714 shapes and 766 975 polygons in the scope `all`), served by the release build of the branch over the Unix socket on the same host (28 cores, shared: load average 4 to 18), each number measured once. The check of every shape (`all`) has 338 425 markers (7 807 shorts, 73 404 cut shorts, 17 301 metal spacing, among others); the check of the routed wiring (`routed`) has 25 532.

| | 28 threads | 1 thread |
| --- | --- | --- |
| job `drc:all`: the check and the indexes (wall, CPU) | 0.56 to 0.62 s, 7.6 to 8.2 s | 3.9 to 5.4 s, 3.9 to 5.4 s |
| job `drc:routed` (wall, CPU) | 0.35 s, 7.0 s | 4.8 s, 4.8 s |
| peak resident memory of the served process | 1.13 to 1.20 GB (the pyramid and every check run on it) | 324 MB |

The check speeds up 7 to 9 times at 28 threads, a parallel efficiency of about 0.5 (CPU time over wall time times threads), on a check of half a second where the windows of the check are the units; the peak memory grows with the engines of the windows held at once, which the rule checker bounds by the threads.

Requests on the ready check of `all` (338 425 markers): `route.check` 5 ms (the counts of the model, no check); the first page of 50 markers with the columns of the list 22 ms (the name index of the owners is built by it) and 0.5 ms after; a page of the markers on `met2` 0.5 ms; the count of `metal_spacing` on `met2` (5 889) 0.2 ms; the count in a box of 60 × 40 µm (3 577) 0.4 ms; `design.object` of a marker 0.2 ms.

Tiles of the same check, each cold, at every level of the pyramid (the levels 0 to 4, a tile of 1048 µm to 65 µm):

| Group | Level | Tiles | Mean | Largest | Largest blob |
| --- | --- | --- | --- | --- | --- |
| bins | 0 | 1 | 0.5 ms | 0.5 ms | 1.7 KB |
| bins | 4 | 81 | 0.09 ms | 0.35 ms | 0.2 KB |
| markers | 0 | 1 | 8.0 ms | 8.0 ms | 117 KB (thinned to 60 000) |
| markers | 2 | 9 | 1.3 ms | 3.1 ms | 82 KB |
| markers | 4 | 80 | 0.42 ms | 0.97 ms | 19 KB |

What the GPU gets: a marker or a bin is one instance of 24 bytes. A view of the panel's canvas at 8 points per µm has 10 070 markers in it and the densest tile at level 4 has 8 868; at 2 points per µm, where the markers give way to the bins, the view holds 158 941 markers, so the tiles of a frame hold at most their cap each (60 000). Below that the whole die is at most 196 bins of 40 µm. The GPU time of a frame was not measured: the host has no GPU.

Tests: the indexes list what a scan lists (by rule, layer, owner and box), the bins count every marker once and the quarters of a tile hold the bins of the tile, and the model is the same at 1 and 4 threads; `route.check`, pages, filters, counts (also after a marker) and objects of a served view are what a session gives, and the markers are refused before the check of the scope is ready; the tile groups are named by scope and build and a stale name is a 404; the tile format reads back and refuses damaged input; a marker of one DBU is drawn at the least size in the hue of its rule and not at all when its rule kind is off (on the software adapter); the model of the panel asks what it shows and drops answers of another content id, scope or build; the panel draws every part inside the owner's sizes (1100 × 450 and 900 × 450 points) on the real check of the Ibex.

## What would change it

A design whose markers in a tile at 2 points per µm are many more than the cap would draw them thinned; a smaller bin threshold or a finer bin would then be the choice. A check that takes much longer than a run of the panel would call for an incremental check per edit. A filter the parameters cannot say (a boolean expression over owners) would add the SDC grammar as one more way to ask the same engine.
