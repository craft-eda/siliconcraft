# sc-place

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the placement engines. Today: the placement model (`model.rs`), exact HPWL (`hpwl.rs`), the legality checker (`check.rs`), Abacus legalisation (`lg/`: `abacus.rs`, `segments.rs`), the spectral transforms of the electrostatic solver (`gp/spectral.rs`), the weighted-average wirelength and its gradient (`gp/wa.rs`), the electrostatic density model (`gp/density.rs`), the fillers (`gp/filler.rs`), the global placement state (`gp/mod.rs`), the codes (`codes.rs`) and the knob structs per namespace (`knobs.rs`; only `place.global` has fields, the density ones). The commands that call it live in `sc-app` (`place/`).

- Depends on `sc-api`, `sc-core`, `sc-db` and `sc-kernel`, and `rustfft` (pinned) and `libm` for the transforms. `sc-io` and `sc-libbuild` are dev-dependencies of the tests (Bookshelf fixtures).
- Codes use the prefix `PLC`, in `CODES`. Ranges: `PLC00xx` model, `PLC01xx` checker, `PLC0201` to `PLC0203` wirelength, `PLC0301` spectral (bin count), `PLC0311` to `PLC0315` density, `PLC0601` to `PLC0604` legalisation; later work takes `04xx` solver, `05xx` mixed size, more of `06xx`, `070x` swap and reordering, `075x` matching, `08xx` timing weights.
- Design pages: `placement-model.md`, `global-placement.md`, `legalisation.md`. Test: `nix develop -c cargo nextest run -p sc-place`.

## Invariants

- Every algorithm cites a publication in its doc comment and on its design page. A default comes from a publication or a named measurement.
- HPWL is exact: every coordinate is doubled, so a pin on a half unit is exact and nothing is rounded. A pin sits at the lower-left corner of its object plus `pin_off2 / 2`, with the orientation passed by the caller applied (wirelength and checker take an orientation array).
- `PlaceModel::build` fails before any work on a design it cannot place, with a named code, and never changes the design. It checks `Job::check` only; the commands charge work units (`place.check`: nets after the wirelength, objects after the check).
- The checker works on arrays, not on the database, and compares fixed objects with the model's snapshot positions. All its kinds are errors, and `place.check` with `require: legal` raises them as error diagnostics; with `require: report` it raises the one note `PLC0107` (placement not legal yet) with the counts instead.
- The model walks a hierarchy in which every module has one instance (`design.uniquify`) with `sc_db::hier`; a shared module is `PLC0003`.
- Parallel work uses only `sc-kernel` building blocks. Float sums are fixed point (`hpwl_f64`) or serial in a fixed order (`wa`).
- No `HashMap` iteration reaches output (the pin tables are lookups only).
- The WA wirelength subtracts the net maximum and minimum before `exp` (`libm::exp`). Partials are per pin, gathered per object in `obj_pins` order, and the total is summed in net order, so bits do not depend on threads or `grain`. A non-finite net is `PLC0201`, never skipped.
- Legalisation is serial (no thread count in the result): cells in (x, object ID) order, integer arithmetic for positions and costs (`i64`, `i128`, `u128`), floats only for the reported distances, summed in object order. Cells take whole sites; a legal multi-row object is an obstacle, any other is `PLC0602`; a cell that fits nowhere is `PLC0601`. `LG_CHARGE_BATCH` only sets the charge granularity. `legalize` rejects overlapping rows (`PLC0603`) and checks its own result (`PLC0604`); a movable object is a cell or a tall object by its master height in the north orientation, never by its snapshot orientation.
- The spectral transforms use `FftPlannerScalar` (no vector kernels) and `libm` twiddles, so their bits do not depend on the thread count or the vector kernels (`rustfft`'s internal twiddles use the platform maths library, so bits can differ across platforms); one row per `for_chunks_mut` task. `idct2(dct2(a)) == a` with no factor left to the caller.
- The density charge map is fixed point (`CHARGE_SCALE`, a bin's area is 1), added into one `FixedAccum` by every task, so its bits do not depend on threads. The field is gathered per object in bin order. Frequencies are physical (`pi u / (m bin_w)`, `pi v / (m bin_h)`): bins are rectangular when the core is not square, and `Spectral` itself is per bin. The gradient is the field averaged over the object (ePlace15 Eq. 16), not the exact slope of the energy.
- Fixed objects, hard blockages and gaps between rows are one fixed charge: the part of the core that no row segment covers, scaled by `rho_t`; a movable macro (taller than a row) is scaled the same way, and the fillers' count accounts for it. The overflow uses the unsmoothed area. It relies on the segments excluding fixed objects and hard blockages; a change to the segments changes it.
- `PLC0311` (movable area over capacity), `PLC0312` (density knob range), `PLC0313` (position not finite in the density model) and `PLC0314` (too many charges for fixed point) and `PLC0315` (filler count over the 64 per object guard) each mean one thing; `bins_max` out of range is `PLC0312`, not the spectral `PLC0301`; `PLC0203` is the wirelength's position code.

## Recurring mistakes

- Do not widen a code. `PLC0010` (row shape), `PLC0011` (row site), `PLC0012` (pin position), `PLC0013` (site size) `PLC0106` (truncated overlap count) and `PLC0107` (placement not legal yet, a note) exist because the first codes do not mean those.
- A test design that needs a pin on a half unit or a site of size 0 cannot come from Bookshelf (the loader refuses it); change the library in the test instead (`load_db` in `tests/common`).
- The kind names of `PLC0101` to `PLC0105` live in `codes::KINDS`; `sc-app` reads them from there.
- A new object kind or a new fixed-object rule changes `PLC0101` and the segments together.
