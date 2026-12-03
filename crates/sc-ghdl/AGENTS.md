# sc-ghdl

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-worker`, its same-layer exception. Owns the request of the GHDL worker: the settings that decide what GHDL reads (`bundle.rs`: `VhdlStd`, `GhdlOptions`, `GhdlLimits`, `GHDL_LIMITS`), the knobs that set them (`knobs.rs`: `GhdlKnobs`, group `frontend`, and `GhdlOptions::from_knobs`), the canonical bytes of a request (`bundle()`, `REQUEST_FORMAT`, `REQUEST_VERSION`), `request()` and `worker_request()` (the job that the worker `ghdl` runs, with the names of its request and answer files). It reads no exchange and knows no design database.

- Depends on `sc-api` (the knob macro and diagnostics), `sc-worker`, `schemars`, `serde` and `serde_json`.
- Has no codes. `sc-frontend` re-exports the bundle module, reads the exchange and raises the `RTL` codes.
- Keep this crate free of `sc-frontend`, `sc-db`, `sc-word` and the other frontend and synthesis crates.
- Test: `nix develop -c cargo nextest run -p sc-ghdl`.

## Invariants

- The bundle is canonical JSON: no whitespace, members in the order of the structs, tables in the order the caller gives them. A change of its bytes is a change of `REQUEST_VERSION` and of the worker.
- Every source carries its VHDL library name (`work` by default) in analysis order.
