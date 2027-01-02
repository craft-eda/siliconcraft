# sc-ghdl

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-worker`, its same-layer exception. Owns the request of the GHDL worker: the settings that decide what GHDL reads (`bundle.rs`: `GhdlOptions`, `GhdlLimits`, `GHDL_LIMITS`), the canonical bytes of a request (`bundle()`, `REQUEST_FORMAT`, `REQUEST_VERSION`), `request()` and `worker_request()` (the job that the worker `ghdl` runs, with the names of its request and answer files). It reads no exchange and knows no design database.

- Depends on `sc-worker`, `schemars`, `serde` and `serde_json`.
- Has no codes and no knobs: the settings of VHDL that hold for every reader, and their knobs, are in `sc_frontend::vhdl`, and `sc_frontend::ghdl` makes `GhdlOptions` from them. `sc-frontend` re-exports the bundle module, reads the exchange and raises the `RTL` codes.
- Keep this crate free of `sc-frontend`, `sc-db`, `sc-word` and the other frontend and synthesis crates.
- Test: `./dev cargo nextest run -p sc-ghdl`.

## Invariants

- The bundle is canonical JSON: no whitespace, members in the order of the structs, tables in the order the caller gives them. A change of its bytes is a change of `REQUEST_VERSION` and of the worker.
- Every source carries its VHDL library name (`work` by default) in analysis order.
