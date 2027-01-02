# craft-slang

## Purpose

Layer 2, see `xtask/layers.toml`; may use `craft-worker`, its same-layer exception. Owns the request of the slang worker: the settings that decide what slang reads (`bundle.rs`: `SlangOptions`, `Compat`, `CompilationUnit`, `SlangLimits`, `SLANG_LIMITS`), the knobs that set them (`knobs.rs`: `SlangKnobs`, group `frontend`, and `SlangOptions::from_knobs`), the canonical bytes of a request (`bundle()`, `REQUEST_FORMAT`, `REQUEST_VERSION`), `request()` (a bundle for plain source lists with the fixed limits) `worker_request()` (the job that the worker `slang` runs, with the names of its request and answer files) and `ast_json_request()` (the job of its `--ast-json` mode on the same bundle bytes: slang's own AST JSON in `ast.json`). The bundle member `settings` (`SlangSettings`, `SLANG_SETTINGS`, `TRANSLATE_OFF_FORMATS`) holds the settings that no knob changes: the language version, unknown modules, the translate-off formats, the `SYNTHESIS` macro and the analysis switch; the worker has none of its own. It reads no exchange and knows no design database.

- Depends on `craft-api` (the knob macro and diagnostics), `craft-worker`, `schemars`, `serde` and `serde_json`.
- Has no codes. `craft-frontend` re-exports the bundle module as `exchange::bundle`, reads the exchange and raises the `RTL` codes, among them the notes about the options of a request (`RTL0411` to `RTL0415`).
- The equivalence checker (`fc-rtl`) may use this crate and `craft-worker`; it may not use `craft-frontend` (`xtask/AGENTS.md`). Keep this crate free of `craft-frontend`, `craft-db`, `craft-word` and the other frontend and synthesis crates.
- Design pages: `design/equivalence-check/slang-settings.md` and the RTL frontend page.
- Test: `./dev cargo nextest run -p craft-slang`. The bundle bytes are checked in `craft-frontend` (`exchange/tests.rs`) and by `cargo xtask frontend check`.

## Invariants

- The bundle is canonical JSON: no whitespace, members in the order of the structs, tables in the order the caller gives them. A change of its bytes is a change of `REQUEST_VERSION` and of the worker.
- `SLANG_LIMITS` equals the defaults of slang 12.1 (the pin of `nix/slang.json`).

## Recurring mistakes

- A new slang option is a field of `SlangOptions` and a knob of `SlangKnobs` with a note in the worker and a row on `design/equivalence-check/slang-settings.md`, in the same commit.
