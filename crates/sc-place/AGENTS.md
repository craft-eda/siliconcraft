# sc-place

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the placement engines. Today: the placement model (`model.rs`), exact HPWL (`hpwl.rs`), the legality checker (`check.rs`), the spectral transforms of the electrostatic solver (`gp/spectral.rs`), the weighted-average wirelength and its gradient (`gp/wa.rs`), the global placement state (`gp/mod.rs`), the codes (`codes.rs`) and the empty knob structs per namespace (`knobs.rs`). The commands that call it live in `sc-app` (`place/`).

- Depends on `sc-api`, `sc-core`, `sc-db` and `sc-kernel`, and `rustfft` (pinned) and `libm` for the transforms. `sc-io` and `sc-libbuild` are dev-dependencies of the tests (Bookshelf fixtures).
- Codes use the prefix `PLC`, in `CODES`. Ranges: `PLC00xx` model, `PLC01xx` checker, `PLC0201` to `PLC0203` wirelength, `PLC0301` spectral (bin count); later work takes `031x` density, `04xx` solver, `05xx` mixed size, `06xx` legalisation, `070x` swap and reordering, `075x` matching, `08xx` timing weights.
- Design pages: `placement-model.md`, `global-placement.md`. Test: `nix develop -c cargo nextest run -p sc-place`.

## Invariants

- Every algorithm cites a publication in its doc comment and on its design page. A default comes from a publication or a named measurement.
- HPWL is exact: every coordinate is doubled, so a pin on a half unit is exact and nothing is rounded. A pin sits at the lower-left corner of its object plus `pin_off2 / 2`, with the orientation passed by the caller applied (wirelength and checker take an orientation array).
- `PlaceModel::build` fails before any work on a design it cannot place, with a named code, and never changes the design. It checks `Job::check` only; the commands charge work units (`place.check`: nets after the wirelength, objects after the check).
- The checker works on arrays, not on the database, and compares fixed objects with the model's snapshot positions. All its kinds are errors, and `place.check` with `require: legal` raises them as error diagnostics; with `require: report` it raises the one note `PLC0107` (placement not legal yet) with the counts instead.
- The model walks a hierarchy in which every module has one instance (`design.uniquify`) with `sc_db::hier`; a shared module is `PLC0003`.
- Parallel work uses only `sc-kernel` building blocks. Float sums are fixed point (`hpwl_f64`) or serial in a fixed order (`wa`).
- No `HashMap` iteration reaches output (the pin tables are lookups only).
- The WA wirelength subtracts the net maximum and minimum before `exp` (`libm::exp`). Partials are per pin, gathered per object in `obj_pins` order, and the total is summed in net order, so bits do not depend on threads or `grain`. A non-finite net is `PLC0201`, never skipped.
- The spectral transforms use `FftPlannerScalar` (no vector kernels) and `libm` twiddles, so their bits do not depend on the thread count or the vector kernels (`rustfft`'s internal twiddles use the platform maths library, so bits can differ across platforms); one row per `for_chunks_mut` task. `idct2(dct2(a)) == a` with no factor left to the caller.

## Recurring mistakes

- Do not widen a code. `PLC0010` (row shape), `PLC0011` (row site), `PLC0012` (pin position), `PLC0013` (site size) `PLC0106` (truncated overlap count) and `PLC0107` (placement not legal yet, a note) exist because the first codes do not mean those.
- A test design that needs a pin on a half unit or a site of size 0 cannot come from Bookshelf (the loader refuses it); change the library in the test instead (`load_db` in `tests/common`).
- The kind names of `PLC0101` to `PLC0105` live in `codes::KINDS`; `sc-app` reads them from there.
- A new object kind or a new fixed-object rule changes `PLC0101` and the segments together.
