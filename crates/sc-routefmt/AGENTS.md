# sc-routefmt

## Purpose

Layer 1, see `xtask/layers.toml`. The global routing file formats, with no database: the ISPD 2018 route guide reader (`guides/`: the file form only, `sc-app` has `io.read_guides`) the ISPD 2008 global routing problem reader and route reader and writer (`ispd08/`) and the ISPD 2024 routing resource, net and route readers and route writer (`ispd24/`). Each has a construct table (`constructs.rs`), an inventory (`data/guides-inventory.tsv`, `data/ispd08-inventory.tsv`, `data/ispd24-inventory.tsv`) and its codes in `codes.rs`: `GDE0001` to `GDE0003`, `IGR0001` to `IGR0006`, `IGR0101` to `IGR0104` (ISPD 2008) and `IGR0201` to `IGR0202`, `IGR0301` to `IGR0303`, `IGR0401` to `IGR0402` (ISPD 2024).

- Depends on `sc-api` and `sc-format` (spans, `ReadResult`, `check_len`, the construct table helpers). No other workspace crate and no external crate.
- Codes use the prefixes `GDE` and `IGR`, in `CODES`; all of both prefixes are here.
- `sc-app` (`io.read_guides`) and `xtask-stack` (`bench ispd2008`, coverage) use it. Design page: `design/platform/crate-layering.md`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every construct of an inventory is in its construct table as supported, ignored with a note, or error, and every row has an inventory entry. Rows the references do not list are `extra` entries with a reason. `tests/it/keywords.rs` and `cargo xtask coverage` check both directions.
- Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets. Lists grow with the lines present, never by a count of the file.

## Recurring mistakes

- ISPD 2008 (`ispd08/`): `read` takes the problem file (grid, per-layer capacities, widths and spacings, origin and tile, nets with pins, capacity adjustments); layers count from 1 as in the file. `IGR0001` to `IGR0006` are the problem (`IGR0005`, a note: no adjustment count, which `eval2008.pl` accepts; `IGR0006`, a note: nets wider than a layer minimum, which the evaluator charges by their own width), `IGR0101` to `IGR0104` the route (`IGR0103`, a note: a segment count that differs from the segments; `IGR0104`: layer 0). The problem may hold any number of adjustment groups, as the evaluator reads them. `write` emits `name id count`, one `(x,y,l)-(x,y,l)` line per segment and `!`, and `read_route` of the text gives the nets that were written (`WRITTEN`). The contest evaluator, not this crate, decides overflow and wirelength (`cargo xtask bench ispd2008`).
- ISPD 2024 (`ispd24/`): three files, each with its own reader. `read_resources` takes the routing resource file (layers, grid, the cost weights, the edge lengths, and per layer the direction, the minimum length and a capacity per cell); `read_nets` takes the net file and the grid to check against (a net is a name and its pins, a pin is one or more access points `(layer, x, y)`); layers count from 0 as in the files. `IGR0201` and `IGR0202` are the resources (form, value), `IGR0301` to `IGR0303` the nets (form, an access point outside the grid, a name that appears twice), `IGR0401` and `IGR0402` the route (form, a segment that is not straight or not ordered from low to high, which the contest evaluator refuses). `write_route` emits the name, `(`, one `xl yl zl xh yh zh` line per segment and `)`, and `read_route` of the text gives the nets that were written (`WRITTEN`). The capacity table is sized by the values read, never by the counts of the first line. The contest evaluator, not this crate, decides overflow and the score.
- Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite.
- Do not add a dependency on `sc-db` or `sc-io` here.
