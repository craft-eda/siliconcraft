---
title: RTL frontend
---

## Decision

RTL reaches the Word IR in two commands, with the elaboration in a separate process.

- **`rtl.read`** (mutation, undoable, experimental) stores the sources, headers, include directories, defines and the compilation-unit mode in the `rtl` extension. The mode, `single` or `per_file`, is a required parameter, because IEEE 1800-2023 3.12.1 leaves it to the tool. Every file is read before the transaction starts, so a failed read leaves the design as it was. A file that cannot be read is `IO0002`, one above `u32::MAX` bytes is `IO0001` (refused before it is read), one that is not UTF-8 is `RTL0001` with the byte offset. A second read is `RTL0003`.
- **Step hash of `rtl.read`.** The bundle is exactly the files in `sources` and `headers`, which are declared inputs: the key holds one content digest per file, in param order, and no path of the host. `include_dirs`, `defines` and `roots` are plain strings in the params, so they are in the key as written. `rtl.read` never opens a directory: it does not walk `include_dirs` or `roots`, and the worker gets only the stored texts and the logical directory names. A file under an include directory or root that is in neither list is not in the bundle, so the worker cannot see it and it cannot change the result. Adding one keeps the hash; listing it in `headers` puts its content in the key. A changed file of the bundle makes resume after `rtl.read` fail with `APP0602`. The digests hold content only, so the same files at another checkout path give the same digests and the same stored logical names; the step hash as a whole also covers the param strings, so it is equal when the flow text is equal. No directory is walked, so there is no walk limit to state or measure.
- **Logical paths.** The design stores logical paths only, so no host directory reaches the Word IR, a diagnostic or `events.jsonl`. A root `NAME=DIR` maps a path under `DIR` to `NAME/<path relative to DIR>`; the first matching root in order wins, and a root that is not written `NAME=DIR` is `RTL0007`. A path under no root is kept as given and must be relative without `..` and `.` segments, else `RTL0005`; an empty segment is `RTL0006`. Messages and the read errors name the logical path (`RTL0005` names only the last segment).
- **`synth.elaborate`** (mutation, undoable, cancellable, experimental) takes the top modules (at least one, `RTL0008` otherwise) and parameter overrides `NAME=VALUE` (`RTL0009`). It reads the pinned worker `slang` through `sc-worker`, runs the exchange check, lowers the exchange (`rtl-lowering.md`) with the knobs `frontend.unroll_limit` and `frontend.array_warn_bits` and the library set of the design, and verifies the Word IR structurally. On success it sets the `word` extension in one transaction. `word.golden` is not written here.
- **Worker and exchange.** The worker is a pinned binary: slang elaborates, and its answer is a canonical, versioned JSON exchange that the checker validates before lowering (`RTL01xx`). The request is a bundle of the sources, the include directories, the defines, the unit mode, the tops, the overrides and fixed limits. A worker that sends a bad exchange fails the command with an `RTL01xx` code and nothing is written. The CI worker `sc-fake-slang` answers with the exchange in the header `sc-fake/exchange.json`.
- **Uniquified modules.** One Word module per distinct definition and parameter values; the first keeps the name of the definition and later ones are `<def>__<k>`.
- **Determinism.** The same sources give the same exchange, Word IR and checkpoint. The tests run the flow twice and compare the checkpoint bytes and the events.

## Evidence

- IEEE 1800-2023 3.12.1 (compilation units), 23.3 (module instantiation), and the lowering clauses cited in `rtl-lowering.md`.
- Tests in `crates/sc-app/tests/frontend_commands.rs`: `rtl_read_contract`, `elaborate_contract`, `frontend_knobs_are_registered`, `rtl_read_stores_the_sources`, `rtl_read_twice_is_rtl0003`, `rtl_read_non_utf8_is_rtl0001`, `rtl_read_unreadable_is_io0002_and_big_is_io0001`, `rtl_read_roots`, `rtl_read_bad_roots_are_rtl0007`, `rtl_read_bad_define_and_duplicate_path`, `elaborate_through_fake_worker`, `failed_elaborate_leaves_design_untouched`, `lowering_errors_fail_with_their_codes`, `elaborate_without_workers_is_wrk0001`, `elaborate_without_rtl_and_without_workers_is_rtl0010`, `elaborate_without_rtl_top_or_bad_parameter`, `elaborate_warnings_and_notes_are_emitted`, `library_cells_resolve_through_the_design_libs`, `elaborate_is_deterministic`, `resume_after_elaborate`, `changed_header_refuses_resume_after_read`, `new_unlisted_file_under_include_dir_is_not_read`, `bundle_content_does_not_depend_on_the_checkout_path`, `events_hold_no_absolute_path` and `section_registry_has_rtl`.
- Tests in `crates/sc-frontend/tests/lower.rs`: `built_cases_lower_to_golden` (goldens in `tests/word/built`), `recorded_cases_lower_to_golden` (the exchanges that the pinned worker wrote, goldens in `tests/word`, written by `cargo xtask frontend record`; a case that does not lower has no golden and is listed with its first error code), `recorded_cases_without_golden_fail_as_listed`, `recorded_unsupported_mix_gives_rtl0302_and_rtl0301`, `peaks_record_the_largest_unroll` and `unsupported_mix_fails_with_codes_and_notes`.

### Corpus

`cargo xtask frontend corpus [--design ibex|epfl|sv-tests]` (shell `.#synth`, nightly job) runs the corpus of `bench/frontend` through `rtl.read` and `synth.elaborate` with the pinned worker. Every input is pinned by nix: Ibex at `a896ef2` (`nix/ibex-src.nix`), the EPFL suite at `82d8cc6` (`nix/epfl.nix`) and sv-tests at `db159ad` (`nix/sv-tests.nix`); the shell sets `SC_IBEX`, `SC_EPFL` and `SC_SV_TESTS`. The files are read with the roots `IBEX=$SC_IBEX` and `BENCH=<repo>/bench/frontend`, so every logical path is the same on every machine.

- **Ibex** (`ibex.toml`): the `small` configuration of `ibex_configs.yaml`, top `ibex_top`, one compilation unit, `SYNTHESIS` defined. The corpus does not instantiate the library clock gate cell, so `bench/frontend/ibex/prim_clock_gating.sv` (an `always_latch` for the enable and a bitwise `&` with the clock) replaces `prim_clock_gating`; the report names it.
- **EPFL** (`epfl.toml`): the 20 Verilog circuits (10 arithmetic, 10 random and control), each from its own top.
- **sv-tests** (`sv-tests.tsv`): the selection rule is every `.sv` or `.v` file anywhere below the directory of chapters 5, 6, 7, 9, 10, 11, 12, 13, 22, 23 and 26 that declares a module and that no other file of the chapter includes by name (the included files are helpers, given to every test of the chapter as headers). The top is `:top_module:`, else `top`, else the first module. The command recomputes the set and requires it to equal the file, row by row. A row is `ok` or the first error code. A test marked `:should_fail_because:` must not be accepted.
- Ibex and every EPFL circuit must elaborate, verify without an error and give byte-identical encoded `word` sections over two runs, and Ibex and EPFL raise no warning of the frontend (slang's own warnings, `RTL0402`, are printed: 143 for Ibex). The report is deterministic: no time and no path. A full run also fails when a knob default differs from the value derived below.

Result at the pins: 464 sv-tests, 294 `ok`, 134 `RTL0302` (28 constructs, all `Error` rows of the construct table: `queue` 29 tests, `string` 29, `dynamic array` 27, `associative array` 19, `tagged union` 10, built-in method calls 8, string literals 7, `real` 5, and the rest 4 or fewer), 29 `RTL0401` (slang errors, 28 of them tests marked `:should_fail_because:`), one each of `RTL0131`, `RTL0405` (an include outside the bundle) and `RTL0218` (`always #5`), 2 `RTL0201` (z constants in `casex` and `casez` net initialisers) and 2 `RTL0202` (multiple drivers, marked should-fail). Each error is the documented behaviour.

## Limits measured on the corpus

`cargo xtask frontend corpus` reads each size from the lowering of the exchange of the same request (`Lowered::peaks`, `frontend.array_warn_bits` 0 so that every array is listed). Inputs: Ibex `small` (29 modules, 11626 ops, 112 registers), 20 EPFL circuits (up to 484066 ops) and 464 sv-tests.

| Limit | Value | Provenance | Measured | Load |
|---|---|---|---|---|
| `frontend.unroll_limit` | 65536 | proposed | 61 loop iterations in one procedure (Ibex); 1 inlined call; 4 iterations in the sv-tests subset (`foreach-synth`); EPFL none. The rule (largest unroll times 4, rounded up to a power of two) gives 256 | the default is 1000 times the peak; it stays until a corpus with more loop-heavy designs exists |
| `frontend.array_warn_bits` | 4096 | the largest array variable of Ibex and EPFL times 2, rounded up to a power of two | 2048 bits (`mhpmcounter`), 1024 bits for the register file `rf_reg`; EPFL has no array; the sv-tests subset reaches 65536 bits (`chapter-7/arrays/multidimensional/multi.sv`) | 2048 x 2 = 4096, so Ibex and EPFL give no `RTL0212`; the sv-tests cases above it give the warning. The corpus measures array variables only; the default also applies to constant tables read with a computed index (`RTL0250`), which it does not measure |
| `MAX_SPLIT_BITS` | 2^20 result bits | proposed | 0 bits: no cycle of bitwise ops that exists only by width in any corpus design | the value is not exercised by the corpus; it bounds the work of one split and stays proposed |
| `MAX_EXCHANGE_BYTES` | 1 GiB | proposed | 135029061 bytes for `epfl-hyp` (484066 ops), 1848780 bytes for Ibex, 4418 bytes for the largest sv-test | the largest design is 12.6 percent of the limit |

A loop of more than 65536 iterations in one procedure is `RTL0209`, and more than 65536 inlined calls `RTL0238`; the knob changes the limit. `cargo xtask frontend corpus` fails when a corpus peak reaches a proposed limit (`unroll_limit`, `MAX_SPLIT_BITS`, `MAX_EXCHANGE_BYTES`) or when `array_warn_bits` differs from its rule, and prints the peaks and the rule values as evidence.

## Revisit when

- A command reads a directory (for example `rtl.read` collecting headers from `include_dirs`): it then needs a directory input kind in the step hash, with a bounded walk, a canonical order and root-relative names.

- The slang pin moves: the recorded exchanges and their goldens are written again.
- A design needs an `inout` port, interfaces, or `onehot_mux` from `unique`.
- A design instantiates a library cell whose ports differ from the names in the connections.
- A corpus with more loop-heavy designs than Ibex, EPFL and sv-tests exists: `unroll_limit` is then set by its rule over the peaks. The same holds for a design that makes `MAX_SPLIT_BITS` or `MAX_EXCHANGE_BYTES` matter, or an array above 4096 bits that should not warn.
