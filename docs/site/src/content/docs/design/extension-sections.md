---
title: Extension sections
---

## Decision

Crates above `sc-db` (the word level and the bit level) store their data in the design and in checkpoints through extensions. An extension is a value that implements `db::ext::Extension` and that a design holds under the name of its `ExtensionDef`. The definition lists the checkpoint sections the value owns, with their element types, and a loader that builds the value from them. A `SectionRegistry` lists the definitions a build reads. `Db::from_checkpoint`, `read`, `read_owned` and `migrate` take the registry; `write` takes none and writes every extension in the design.

Ownership is by exact section name: a core section from `SECTIONS`, else the registered definition that lists it. A file section with no owner is `UnknownSection` (`DB0108`), so a file from a build with more extensions is refused and not read with data dropped. An extension is present when any of its sections is. Then all of its sections must be present with their element types, else the file is malformed (`DB0106`) and the message names the missing section. A registered extension with no section in the file is absent.

`SectionRegistry::register` rejects a definition with `DB0301` when:

- the name is not lower-case segments `[a-z][a-z0-9_]*` joined by `.`;
- the name is already registered, or equals a core table prefix (the part of each `SECTIONS` name before the first `.`, derived from the table);
- the definition lists no section, a section that does not start with `<name>.`, sections that are unsorted or repeat a name, or a section that is a core section or belongs to another registered definition.

Nested names such as `word` and `word.golden` are allowed.

The writer merges the core sections and the extension sections and sorts them by name. An extension whose `sections()` differ from its definition in names or element types fails the write. A row limit by suffix serves the string pools: a section whose name ends in `.bytes` may have up to `u64::MAX` rows, one ending in `.offsets` up to `u32::MAX + 1`, any other `u32::MAX`. Extension string pools are named `<name>.strings.offsets` and `<name>.strings.bytes`; the writer and the reader reject a pool whose names do not end in `.offsets` and `.bytes`.

A loader checks every datapath region ID it reads against `ExtReader::core_len("dp_regions")`. An ID at or above that count is malformed (`DB0106`). A dead region is allowed, because a frozen copy may name a dissolved one. Extension IDs are row indexes in the extension's own tables; dead rows stay, so IDs are not reused within a value. Compaction copies extensions unchanged and keeps the region high-water mark.

The region table and `insts.dp_region` are core sections, because the tags live at every level. `Txn::dissolve_dp_region` and `Txn::merge_dp_regions` call `Extension::retag` on every extension and set each returned value in the same transaction, so no level keeps a tag that another level dropped. The note names the netlist and each extension that changed.

Extensions are journalled by whole-value replacement. A value is built over copy-on-write columns, so a changed value shares every untouched chunk with the old one, as `replace_place_columns` does. The journal op keeps the replaced value, and undo restores the design from the group, so it restores every extension as well.

## Evidence

- `crates/sc-db/src/ext.rs` tests: `register_rejects_bad_defs`, `extension_round_trips` (70 000 rows, two chunks, second write byte-identical), `unregistered_extension_section_is_db0108`, `incomplete_extension_is_malformed`, `extension_chunk_corruption_detected`, `extension_region_out_of_range_is_malformed`, `extension_undo_redo`, `compaction_keeps_extensions`, `dissolve_retags_extensions`.
- Chunk sharing, measured by `extension_edit_shares_chunks`: after a change to row 69 999 of a 70 000-row column, chunk 0 is the same allocation in the old and the new value and chunk 1 is not.
- The core file layout does not change: the schema version stays 1 and the golden checkpoint hash is the same.

## Revisit when

- An extension needs its own ID high-water mark, for example because IDs must not be reused across a compaction.
- An extension must be read by a build that does not know it.
