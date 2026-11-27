# sc-word

## Purpose

Layer 1, see `xtask/layers.toml`; may use `sc-db` and `sc-irtext`, its same-layer exceptions. Owns the Word IR, the word-level circuit of synthesis: the model (`ir.rs`, `op.rs`, `ids.rs`, `bits.rs`), the checkpoint extension (`ext.rs`, values `WORD` and `WORD_GOLDEN`), the verifier (`verify/`), the text form (`text/`), the names of sequential ops (`seqname.rs`: `bit_count`, `bit_names`, `Overlaps`), the reference evaluator (`eval.rs`, the reference Word IR interpreter) and its word-parallel form (`eval_parallel.rs`) and the knobs (`knobs.rs`). Readers outside the crate get the register flags and the predicate of an `icmp` through `WordIr::reg_shape` and `WordIr::icmp_pred`, not through the attribute words.

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-irtext` (the lexer, layout rules and printing helpers of the text form, shared with `sc-bit`), `serde_json` and `num-bigint` (the evaluator). The `testing` feature exposes `fuzz` to other crates' tests.
- Codes use the prefix `WRD`, in `CODES` (`src/codes.rs`).
- `text::parse` takes a `Txn`; `text::parse_with` takes any `text::RegionSink` (`Txn` implements it, `text::Detached` stores nothing) and `parse` calls it. `tests/it/parse_with.rs` holds the two equal.
- Design page: `design/frontend-and-synthesis/word-ir.mdx`; the extension mechanism is in `design/platform/extension-sections.md`.
- Test: `nix develop -c cargo nextest run -p sc-word`.

## Invariants

- IDs are row indexes, never reused. A killed op keeps its row and its values.
- Edits and queries of one module (`ops_of`, `replace_uses`, `replace_uses_map`, `kill_op`, `kill_ops`) visit the rows of that module only, through the derived index `mod_ops` (one shared list per module, so an edit after a clone copies the list of its module). They rely on every operand being a value of the op's own module, which the loader checks. `rows_visited` (test builds and the `testing` feature) counts the `get` reads of the op columns `ops_alive` and `ops_module` (not `iter` or `chunk`), and tests bound it; a module filter reads through `get`.
- A pass over one module numbers its values or ops with `ValueRank` and tests membership of IDs with `IdSet` (`rank.rs`): a table over the span of the IDs when they are dense (the lowering builds one module at a time, so they are), a binary search or a hash only when the span is more than a small multiple of the count, so a lookup costs a subtraction and a read whatever the size of the module. `sparse_lookups` (test builds and the `testing` feature) counts the lookups that took the fallback, and tests bound it. `kill_ops` and the cycle check of the verifier use them.
- Op codes are pinned, not taken from enum order. A new op gets the next code.
- Only `clear_dp_region` and `merge_dp_region` change a region tag. `Extension::retag` calls them for a working value and leaves a golden value alone.
- The checkpoint sections are `word.<table>.<column>` and `word.golden.<table>.<column>`, and `word_sections_match_def` pins them. A change updates the extension doc and the golden bytes in the same commit.
- `WordIr::changed_units(&since)` (`units.rs`) lists the chunks of every column that are not the same allocation as in the older clone (`COLUMNS`, `column_name`); the `Extension` impl returns it. A new column goes into it and into `COLUMNS`.
- The verifier returns diagnostics sorted by code, then by object. The text printer is canonical: only the canonical form parses back.
- The text form is normative and has a format page, `formats/word-text.md` (grammar, every op, state, register names, construct table, examples). A change to the accepted text or to its meaning changes the page, keeps the header version `sc.word <version>` until the first release candidate (`parse` refuses unknown versions with `WRD0204`; see the version rule in the root AGENTS.md) and updates the examples in the same commit. `tests/it/text_page.rs` parses and re-prints every example of the page, checks the construct table against the ops, and evaluates every example with the reference evaluator against its `expect` block.
- `text::structurally_equal` compares the live structure of two IRs (dead rows and row numbers do not count), which is what a text can keep; `content_eq` compares rows and needs an IR without dead ops. `sc-frontend/tests/it/text_roundtrip.rs` and `xtask frontend corpus` print, read back and compare every golden, lowered exchange and corpus design with it, and `tests/it/text_page.rs` checks the register names of the goldens against the page grammar.
- The reader is on the verdict path of the equivalence check. `sc_word::fuzz::constructs` has one check per row of the construct table, and `tests/it/text_page.rs` requires that the page examples together hold every row (a new row needs a check and an example). The examples are the seeds of the fuzz target, and `fuzz/dictionaries/word_text.dict` holds every op and predicate. `text/roundtrip_tests.rs` holds the generated-IR round trip (every op kind, boundary widths, escaped names, regions, state) and the checkpoint round trip; a new op needs a case in its generator `all_ops`.
- `WRD0104` is a cycle of bits, not of values: the cycle check of `verify/cycle.rs` builds the word graph and, for a module with a word cycle that needs an instance, `verify/bitcycle.rs` searches the bits of the values on it. The per-op rules (`Rule`, `rule_of`) are the table of the format page, section Combinational cycles; a test holds the two equal, so a change to one changes the other and the version. A word cycle without an instance is always reported, and a bound of the search (`Limits`) keeps the word cycle; the exact rule is on the format page. Instances are bit summaries made once per module (`Memo`), never copies of the callee.
- The text parser and the checkpoint loader take hostile input. Text size and constant width have limits (`WRD0205`).
- The name of a register, latch or clock gate names exactly its bits and shares no bit with another in its module (`WRD0121`); the verifier and the loader count bits (`bit_count`) and never build a name per bit. A backslash quotes the next character of a name.

## Recurring mistakes

- A new op or section needs a row in the `design/frontend-and-synthesis/word-ir.mdx` tables and a case in the generated-IR round-trip test.
- A parse that fails creates no regions in the database.
- Do not write a checkpoint value that the verifier rejects.
- Do not add another Word IR interpreter: passes and tests evaluate with `Evaluator` (or `eval_comb`) and compare with `refines`, never on the bits that both sides care about. The one other form is `ParallelEvaluator` (`eval_parallel.rs`, 64 patterns per `u64`), which has the same value and care rules and is held equal to `Evaluator` by `eval_parallel_tests.rs`. A change to the rule of an op changes both and the test.
