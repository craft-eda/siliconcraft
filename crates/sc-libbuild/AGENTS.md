# sc-libbuild

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-io`, its same-layer exception. Owns the lib build: it turns Liberty and LEF files (or a synthetic source) into a compiled library. `synthetic.rs` builds the library of a Bookshelf design from its masters (`bookshelf.rs`): one routing layer, one core site and a unit delay, with one Bookshelf unit as one micron. It covers merge, units, electrical data, cell families, functions, physical data, the delay fit and the `.sclib` encoding through `sc-db`.

- Codes use the prefix `LB`, in `codes::CODES` (`src/codes.rs`).
- Design pages: `design/library-and-delay/library-identity.md`, `design/library-and-delay/delay-model.md`, `design/formats-and-io/bookshelf-masters.mdx`.

## Invariants

- The input hash is the build cache key. It covers the input files, the fit knobs and the tool version. The body digest is the library identity and does not depend on the tool version or the input paths.
- Cell LEF files are taken in order of the blake3 of their bytes, so file order changes nothing.
- The fit uses `libm`, so fits are the same bits on every host.
- `codes.rs` tests that every `LB` code is registered once. `xtask` checks that each explanation ends with the severity of its code.
- `electrical.rs` stores an integrated clock-gating cell as `Sequential` of kind `ClockGate` (`clock_gate`, see the "Sequential cells" section of `sc-db`'s `format.md`). The codes are `LB0044` (bad value), `LB0045` (roles missing or repeated), `LB0046` (`generic`), `LB0047` (non-integrated attributes), `LB0048` (test or observability tag disagrees with the value) and `LB0049` (role on a pin of the wrong direction). A cell that is not stored as a clock gate gets no `Sequential`, never the flop or latch of its group.
- `units.rs` reads the library thresholds and `slew_derate_from_library` (`LB0050` note for each one that is missing, with the Liberty RM page of its default; `LB0051` for a value out of range, `LB0052` for a lower slew threshold not below the upper one) and the source units; `electrical.rs` reads the six pin-level thresholds into `MasterPin.thresholds` as overrides. The synthetic build stores the published defaults and `source_units: None`, with no note.
- `electrical.rs` checks the variables of a table template against the kind of the table that uses it (Liberty RM R-2020.09 p67): delay and transition tables may use `input_net_transition` and `total_output_net_capacitance`, constraint tables `related_pin_transition` and `constrained_pin_transition`. A known variable in the wrong kind is `LB0053` (cell, arc, table, variable and page in the message) and the table is skipped. A variable the build does not store at all is `LB0040`. Power tables are not read.
- `bus.rs` expands `bus` and `bundle` groups to one pin per member before the merge (`LB0054` no `bus_type`, `LB0055` unknown type, `LB0056` shape invalid or too large, `LB0057` bad `bus_naming_style`, `LB0058` pin group names a bit the bus lacks, `LB0059` bundle without members). A bus has at most 4096 members and a cell 65536 pins after expansion. `physical.rs` sets `Master::estimated` from the LEF property `sc_abstract` and gives the note `LB0060`.
- `route.rs` turns the technology LEF vias, via rules and layer rules into `Library.route` (`LB0063` unknown layer, `LB0064` via layers not bottom, cut and top, `LB0065` unknown via or via rule, `LB0066` polygon not rectilinear, `LB0067` value the reference says to ignore, `LB0068` generated via without rectangles, `LB0069` cell LEF via not stored, `LB0070` via name given twice, `LB0071` generated cuts over 16 per byte of the file, at least 65536). A via polygon is stored as the rectangles that cover it exactly (`rects_of_polygon`); `physical.rs` does the same for pin and obstruction polygons (`LB0072` for one that is not rectilinear). `tests/it/sky130.rs` pins the sky130 vias, rules and resistances.
- `build_multi` (and `lib.build` `extra_liberty`) builds one library from several Liberty files of one corner: each file applied to the masters with its own units and thresholds, which must equal those of the first (`LB0074`); a cell in two files is `LB0005`; the input hash covers the files in order, and with one file it is that of `build_with`. `physical::cell_sites` adds the sites of the cell LEF files (`LB0073` for a name defined twice). `route.rs` stores the widths and run lengths of a `PARALLELRUNLENGTH` table by their floor and a via rule `WIDTH` range by ceiling and floor (both exact for whole-DBU objects, LEF/DEF 6.0 p374 and p105); other lengths off the grid stay `LB0002`. `tests/it/asap7.rs` builds the ASAP7 kit as published (needs `SC_ASAP7`, set by `nix develop`).
- `techrc.rs` holds the wire RC parameter of `lib.build` (`layer_rc`, `via_rc`; `build_multi_rc`): applied to the layers after the LEF is read, covered by the input hash through `TechRc::canonical_bytes` (empty parameter, same hash as before), `LB0075` unknown or wrong-kind layer, `LB0076` note when the LEF has values too (the parameter wins), `LB0077` bad value, `LB0078` layer twice. A routing layer the parameter covers gets no `LB0011`. The LEF is never changed.
- `tests/it/sram.rs` builds the efabless SRAM macros as they are (needs `SC_SKY130_HD` and `SC_SKY130_SRAM`).
- `tests/it/sky130.rs` builds a real library and needs `SC_SKY130_HD`, which `nix develop` sets.

## Recurring mistakes

- A new fit knob goes in `FitKnobs` (`fit.rs`) and its `canonical_bytes`, so `hash` in `build.rs` covers it. It gets a registry knob in `knobs.rs` as a semantic knob with a provenance, and a test like `knobs_change_input_hash` shows that it changes the hash.
- Anything the build cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite.
