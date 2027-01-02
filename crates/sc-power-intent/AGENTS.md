# sc-power-intent

## Purpose

Layer 3, see `xtask/layers.toml`. The power intent of a design: the extension `power_intent` (`record.rs`: `PowerIntent`, the section `power_intent.record`) that holds the `sc_upf::Intent`, the `DesignView` of `sc-upf` on the design and its hierarchy (`view.rs`: `DesignViewOf`), the read of UPF files into the record (`read.rs`: `read_upf`, `FolderFiles`) and the transaction hook that keeps the names of the record valid through the stage `uniquify` and `design.flatten` (`hook.rs`, `paths.rs`). `sc-app` only registers `io.read_upf`.

- Depends on `craft-api`, `craft-core`, `craft-db`, `craft-format` and `sc-upf`; never on `sc-app` or `sc-floorplan`. The conversion of the record into the supply nets of the grid check is done where both crates are known.
- Codes keep the prefix `PWI` (`codes.rs`). One meaning per code; a new failure is a new code.
- Test: `./dev cargo nextest run -p sc-power-intent`.

## Invariants

- The record names objects by `HierPath` (instance paths from the top of the design), never by row, so a compaction does not touch it and `Extension::remap` keeps the default.
- The section is one format byte (1) and the canonical postcard bytes of the `Intent`. The loader checks the format byte, that nothing follows the value and that encoding the value gives the same bytes; a malformed value is `DB0106` naming the section. It never panics on content and allocates nothing by a count read from the file (serde bounds the growth of a sequence; the section is read whole by `ExtReader`).
- `DesignViewOf` owns its tables (the interpreter of `sc-upf` keeps its view `'static`). One pass over the instance, net and port tables in parallel, sorted per module in parallel; scopes are expanded level by level, each level in parallel; only the assignment of scope ids is serial and costs one push per scope. Scopes of one module share one table. A flattened design (the `hier` record holds a tree) is read through that tree: a scope per recorded instance, with its local nets and ports, and the module hierarchy below every kept instance. A vector port or net is one object by its name.
- The hook runs when the `hier` record changed (a new tree, or new copy links). It builds the view before and after the commit, and every name of the record that the view before reached must be reached after: a name that is not is `PWI0004` in the notes of the commit and stays in the record (never dropped). A copy that the stage `uniquify` made gets the model attributes of the module it was made from (`PWI0007`).
- Files are read through `FolderFiles`: a file named on the command line may be anywhere, a file that a UPF file loads must be below the folder of a file named on the command line (symbolic links resolved).
- Determinism: the record and the view do not depend on the thread count.

## Recurring mistakes

- Do not widen a code. The last sentence of an explanation is `Severity: <..>.`.
