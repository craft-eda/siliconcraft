# sc-upf

## Purpose

Layer 2, see `xtask/layers.toml`. The UPF reader for IEEE Std 1801-2018: it runs a UPF file as Tcl in the sandbox of `craft-tclcore`, registers every UPF command as a Tcl command that records into the model (`model/`), and keeps the scope (`scope.rs`). `resolve::resolve` (`resolve.rs`) turns the model and a `DesignView` into the `Intent` (`intent.rs`): domains by 5.7.2, attributes ranked by 5.7.7, the implicit supply ports of Liberty cells, strategies and supply connections as candidates with their class. `write.rs` writes an `Intent` back as UPF (`write`).

- Depends on `craft-api`, `craft-core` (for `HierPath`), `craft-format` and `craft-tclcore`; never on `craft-db` or `sc-io`. The design reaches the reader through `DesignView` (`view.rs`), the files through `Files` (`load.rs`); the caller owns both (`Arc` and `Box`, because the interpreter context is `'static`).
- Codes keep the prefix `UPF` (`codes.rs`). One meaning per code; a new failure is a new code.
- The construct table (`constructs.rs`) and `data/upf-inventory.tsv` list every command and option of Clauses 6, 7 and 11.1 and Annex D, one row each. `tests/it/inventory.rs` checks both ways. A command or option the reader does not read yet is an `Error` row with `UPF0009`; the task that reads it changes the row.
- Test: `./dev cargo nextest run -p sc-upf`.

## Invariants

- The file is split into top-level Tcl commands by `split.rs` (newline or `;` outside braces, quotes and brackets; backslash-newline joins; `#` only at the start of a command) and each is evaluated alone, so the file and the line of the top-level command are known. A command run inside a procedure or a loop carries the line of the top-level command that ran it. The splitter must agree with the rules of Tcl; `tests/it/split.rs` holds the cases.
- Every command records atomically: it checks everything, then records. An error a command of ours raises is kept in the host state when it is raised, so a script that catches it still fails the read (`UPF0004` follows the error). The same holds for the refusals of the dispatch (unknown command, refused host service) through the observer of `craft-tclcore`. An error the script raises itself (`error`, `throw`) is a plain Tcl error: a catch of it is the script's own business, and an uncaught one is `UPF0005`.
- A failing read gives no model. A failing `load_upf -scope` restores the scope, the design top instance and the design top module (`a_failing_load_upf_restores_the_scope`).
- The sandbox has no files: `load_upf` goes through `Files`, which the caller limits to the folders it allows. The reader never panics on file content, never allocates by a count read from the file, and nests `load_upf` to `MAX_LOAD_DEPTH` and commands to `Limits::max_depth`.
- The reader runs on a thread with the stack of `Limits::stack_bytes`. The interpreter is serial: UPF is ordered. Output is identical at any thread count.
- `find_objects` runs against `find::Index`, one sorted table per scope, built once on the first call (in parallel per scope with `rayon`, collected in scope order) and never a design walk per call; `find::Overlay` checks the objects the file made, then the design. Patterns are compiled once per read. The checks that need all domain commands (5.7.9, atomic domains) run after the files (`check_domains`) on the element roots, never on leaves. `tests/measure.rs` (own process, counting allocator, ignored) shows the cost of one more `find_objects` is the same on a design 90 times larger.
- `resolve` runs the domains in parallel and reads the design once, per scope, for the cells it uses; the result is identical at any thread count (`resolve_is_identical_at_1_and_8_threads`). A power model is kept as text and run by `apply_power_model` in the scope of each instance; the first query command starts phase 5 (only the commands of 11.1.1 run).
- `Intent` and every type in it are `serde` types, encoded as postcard (the encoding of the `craft-db` extensions): no `HashMap` in the encoded form, so equal intents encode to equal bytes (`the_intent_round_trips_through_postcard_and_is_the_same_at_any_thread_count`). `apply_power_model` without `-elements` reads a table of the instances by module, built once per read, and costs two binary searches per model and the answer (`tests/measure.rs`, ignored). The library attributes of a cell come through `DesignView::cell_attributes`.
- The writer destructures `Intent` without `..`: a new field does not compile until it is written or listed as provenance in the module doc. It orders commands by file, line, kind and index, writes rooted names, writes a legacy form only for the power state table and for a supply state with `min` and `max`, skips entries a power model made, and returns `Unwritable` for a record UPF cannot express. `tests/it/write.rs` and the round trip in `tests/it/main.rs` (every read of the test files is written and read again) hold it.
- No silent drops: a command or option that is not read is an error or a note with its own code.

## Recurring mistakes

- Do not widen a code. The last sentence of an explanation is `Severity: <..>.`.
- The line of a diagnostic is the line of the top-level command, not of the nested one: molt keeps no line numbers.
