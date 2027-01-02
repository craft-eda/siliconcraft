# sc-steiner

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the Steiner trees of nets, shared by the timer and routing: FLUTE08 (`flute.rs`: exact lookup-table trees up to degree 9, net breaking above), the FLUTE tables (`lut.rs`, data in `data/flute/`), the Prim-Dijkstra tree on the rectilinear spanning graph of ZSN02, made a Steiner tree (`pd.rs`) and the BI1S oracle (`bi1s.rs`, tests only). `steiner()` builds a FLUTE tree up to `SteinerKnobs::pd_degree` pins and a Prim-Dijkstra tree above; `SteinerKnobs::min_length()` is FLUTE at every degree, the tree of the timer's wire estimate (`timing.estimate_tree = min_length`). The tree does not depend on the input order of the pins.

- Depends on `craft-api` and `craft-core`. `sc-bookshelf` (the Bookshelf reader, for the ignored measurement), `blake3` and `proptest` are dev-dependencies. No dependency on the timer, the database or any engine.
- Codes use the prefix `STN`, in `CODES`: `STN0001` malformed FLUTE table.
- The FLUTE tables `POWV9.dat` and `POST9.dat` are in `data/flute/` with their licence and origin (`README.md`), and `lut.rs` embeds them with `include_bytes!`. A build needs no nix and no environment variable. `.gitattributes` marks them `-text`, and the test `embedded_tables_are_unchanged` pins their length and blake3 hash. `THIRD_PARTY.md` holds their notice.
- Design page: `design/timing/steiner-trees.mdx` (the routing pages `design/routing/` name this crate). The measurements behind the timer knobs are on the design page (with the commit they were made at) and the ignored tests of `measure.rs` (`measure_flute_against_pd_on_large_nets`: length, radius and run time of FLUTE against Prim-Dijkstra by net size).

## Invariants

- Every algorithm cites a publication in its doc comment. No clock and no thread count is read; the work count of `steiner_counted` depends on the pins only.
- The spanning graph and the growth of Prim-Dijkstra cost `O(n log n)` for a net of `n` pins (the test `pd_work_grows_as_n_log_n`); the Steinerisation grows with the square of the tree degree of a node. The all-pairs growth `pd::grow_dense` is `cfg(test)`: the reference of the tests and of `measure_sparse_against_all_pairs`, never a production path.

## Recurring mistakes

- Do not edit the FLUTE tables by hand; they are OpenROAD files byte for byte. `lookup` in `flute.rs` follows OpenROAD `flute.cpp`, function `flutes_low_degree` (BSD-3-Clause), for the table conventions (gap and node numbering, the swap of the top pair); the net breaking, the refinement and Prim-Dijkstra are from the papers. Do not read more of the OpenROAD source than that.
- The callers choose the tree: the wire estimate of the timer takes `SteinerKnobs::min_length()` by default, the global router `SteinerKnobs::new` with `timing.pd_degree` (11) and `timing.pd_alpha` (0.45), which sends nets of 12 pins and more to Prim-Dijkstra. A tree test says which of the two it means; `knobs()` of `tests.rs` is the router form.
