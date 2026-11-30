# sc-pass

## Purpose

Layer 2, see `xtask/layers.toml` (same-layer use of `sc-kernel`, for `Env` and `Job`). Owns the contract of a pass and the one runner that runs it:

- `run.rs`: `Subject` (the IR side: verifier, size metrics, whole-subject work, `SubjectCodes`, self-check knobs), `Pass`, `Transition`, `Check<S, T = S>`, `NoCheck` (the check to give for a pass whose meta says `CheckKind::Exempt`: the runner never calls it), `Mismatch`, `run_pass`, `run_transition` and `PassReport`. `run_transition` is the runner of a pass that changes the IR (`lower`: Word to Bit, `techmap`: Bit to netlist): it takes the input by reference, so it is never restored, and the result is another subject; the steps after the pass (the verifier of the result, the charge, the check against the input, the metrics) are `settle`, the one function that both runners call, and a failure hands the result to `Transition::undo` (it drops what the pass left pending or takes back what it committed) while `keep` makes the result final after success (a pass with a store commits there, so a failed check leaves the store as it was). The runner's `settle` owns the charge of the job: the work of the input and, for a pass that edits its subject, of the result (a transition is charged its input only, because the input's work makes the result), then the work of the check, which the check gives (`Check::cost`; the default is the charge times the patterns of the self-check, `lower` and `techmap` say `check.sim_words` words instead). A pass or a check never charges work the runner charges. The pass names its own `SubjectCodes` (the input and the result are subjects of two IRs). `run_pass` verifies the input, keeps the input (`Subject::save`: a clone, or a pinned journal mark for a subject over the database), runs the pass, verifies the whole result, checks it against the input, records the metrics and charges the work, and puts the input back on any error (`Subject::restore`; `keep` ends what `save` pinned);
- `meta.rs`: `PassMeta` (built in a `const`: id, IR, `produces` (the IR a pass that changes the IR hands over, `ir_after`), parts read and written, knobs, option table, codes, metrics, phases, facts, `after`, `hostable`, `gate` (the enable knob), check, units), `CheckKind` (`Output`, `Claims`, `Exempt`), `OutputBy`, `InPassRule`, `IrKind`, `Units`;
- `pipeline.rs`: the text of the `pipeline` key of a flow step: `Pipeline::parse` (grammar, column of the first problem), the tree (`Item`, `PassSpec`, `Nest`; the first segment is `anchor` and `items`, the others `next: Vec<Segment>`, one segment for each IR the pipeline is on, as in `word(lower),bit(dce,techmap),netlist(insert_ties)`; `segments()` lists them all) and `canonical`, the one printer of the text that the step key holds; `IrKind::anchor` and `unit_kinds`. It knows no pass and no knob; `sc-app` `pipeline.rs` checks the text against the registry;
- `rewrite/`: the generic rewrite driver, one for every IR: `Target` (what is rewritten) and `Generator` (a rewrite on it), `run_round` (the waves of one round under the layouts `Disjoint` and `Claims`), `drive` (the round loop with the seeding `WholeEachRound` or `DirtyAfterFirst`), `ClaimIndex` and `Footprint` (claims), `Edits` and `dirty_nodes` (the dirty walk, rules (a) and (d)). The crate knows no IR: node numbers are `u32`, sites and windows are the target's types. Tests: `tests/it/rewrite.rs` (a toy target);
- `names.rs`: the one table of pass names (`PASS_NAMES`), the camel form of an id (the Rust type of the pass), the US spelling check (`BANNED_SPELLINGS`). A new pass is added to the table first; `tests/it/names.rs` and `sc-synth` `tests/it/pass_names.rs` check the table, the case, the spelling and the type name;
- `facts.rs`: `walk`, the facts of a command from its prologue, its passes and its epilogue.

The crate knows no IR and no diagnostic code of an IR. Subjects are newtypes in the crate that owns the IR (`sc-synth`: `WordSubject`, `BitSubject`). The default pipelines of the commands and the checks that tie them to a command are in `sc-app` (`passes.rs`). Design page: `design/platform/pass-infrastructure.md`.

Depends on `sc-api` and `sc-kernel`. Test: `nix develop -c cargo nextest run -p sc-pass`.

## Invariants

- The input of a pass is the clone the runner keeps, never the journal of the database.
- What a pass hands to the check of its own result is its `Pass::Evidence`: `run` returns it, `Check::Evidence` is the same type, and the runner passes the value of that run to the check. A pass keeps no record shared with its check, so a check never reads the record of an earlier run; a run that fails has no evidence and its check does not run.
- The whole result is verified unless no unit changed (`Subject::touched`), and the work charge is the whole subject, before and after, and again for each pattern of the check. `settle` is the one place that charges, except for a pass whose meta says `charges_own_work` (`logic_opt`: it charges each window, because that charge decides which window runs out of budget); `settle` does not charge the subject for it, so the job is charged once.
- On any error the subject is as it was before the call.
- The verifiers of `Subject::verify` and the comparison of the `Check` are self-checks: both run with `run.self_check` only, which is off by default (the note `unchecked` says so). A pass that needs a property of its input tests it itself, whatever the knob says.
- The metrics of a pass are `<prefix>.<pass>.*`, with the prefix of the subject; the order of the metrics is fixed.
- `Subject::touched(&since)` gives the units that differ from the input clone, or `None` when unknown (the subject holds more than the IR and one of the other parts differs). A subject must cover everything its verifier reads. With no unit the result is the verified input, so `run_pass` does not run the verifier on it (a debug build runs it and asserts); `PassReport::touched` is the number of units. A subject that returns `Some(vec![])` for a result that differs lets a bad result pass.
- A pass has no clock: the cost is in work units.
- A check kind states what the check does; the runner does not change a verdict by kind. An open output of an `Output` check is a note or warning that the check raises itself; a `Claims` check fails on an open or refuted claim.

## Recurring mistakes

- Do not put a code of an IR in this crate. The subject names it.
- Do not read a knob here. The subject reads its self-check knobs.
- A new field of `PassMeta` needs a `with_*` method and a check in the registry (`sc-app` `passes.rs`) when its value must agree with the command.
