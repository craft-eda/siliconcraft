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
- Tests in `crates/sc-frontend/tests/lower.rs`: `built_cases_lower_to_golden` (goldens in `tests/word/built`) and `unsupported_mix_fails_with_codes_and_notes`.

## Revisit when

- A command reads a directory (for example `rtl.read` collecting headers from `include_dirs`): it then needs a directory input kind in the step hash, with a bounded walk, a canonical order and root-relative names.

- The slang pin moves: the recorded exchanges and their goldens are written again.
- A design needs an `inout` port, interfaces, or `onehot_mux` from `unique`.
- A design instantiates a library cell whose ports differ from the names in the connections.
- `frontend.unroll_limit` and `frontend.array_warn_bits` are measured on the corpus: both are `proposed` today.
