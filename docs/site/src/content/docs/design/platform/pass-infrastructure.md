---
title: Pass infrastructure
description: One contract for the transforming steps inside a command, and the one runner that runs them.
---

A command is the unit of a flow step: its hash, its checkpoint, its facts and its help. Inside a command, a transforming step that edits one IR is a pass. The crate `sc-pass` (layer 2) holds what every pass shares.

## Decision

A pass is a value of a type that implements `Pass<S>` on a subject `S`, and it runs only through `run_pass`. The crate knows no IR and no diagnostic code of an IR.

```mermaid
flowchart TD
  in["subject (working value)"] --> v1["verify the input: bad_input"]
  v1 --> keep["keep the input as a clone"]
  keep --> run["run the pass"]
  run --> v2["verify the whole result: bad_result"]
  v2 --> chk["check against the input"]
  chk --> rec["metrics and work charge"]
  v1 -.->|"error"| back["subject put back"]
  run -.->|"error"| back
  v2 -.->|"error"| back
  chk -.->|"error"| back
```

- **Subject.** The IR side is a newtype in the crate that owns the IR (`WordSubject` and `BitSubject` in `sc-synth`). It gives the verifier, the size metrics, the whole-subject work, the codes of the runner (`bad_input`, `bad_result`, `mismatch`, `unchecked` and the metric prefix) and its self-check knobs. The synthesis subjects keep their codes `SYN0006`, `SYN0001`, `SYN0002` and `SYN0005` and the metrics `synth.<pass>.*`; a netlist or placed subject brings codes of its own, so no explanation widens.
- **The input is a value.** The runner keeps a clone of the subject as the input of the pass. Several passes of one command run on one working subject and the command commits once (or not at all), so the input of a pass is never read from the journal of the database: the journal holds the state before the command, not before the pass. The clone is cheap where the storage is copy on write; the maps of the Bit IR are copied whole.
- **The whole subject is verified, and charged.** The verifier runs on the whole input and the whole result, and the work of a run is the work of the input plus that of the result, plus the same for each pattern of the check. A pass that touches a small part pays for the whole.
- **Check kinds.** `PassMeta::check` says what the check of the result is, and help shows it. `Output` is the check of an optimiser, by simulation (`self_check_patterns`) or by a proof within a conflict budget: a difference that is proved, or found by simulation, rejects the result and fails the step, and an output that stays open is a warning and a count. `Claims` is the proof of a pass that applies facts (`HoldConstants`, `RegisterCorrespondence`): the check proves the applied set again and fails the step on any claim that is open or refuted, and it runs under the same switch as the others (`synth.self_check` off skips it, with the note `SYN0005`); a claim that cannot be decided is dropped inside the pass, with what rests on it, before the pass applies anything (`InPassRule`). `Exempt` has no check and gives the reason.
- **The self-check knobs belong to the subject.** `synth.self_check` and `synth.self_check_patterns` are read by the synthesis subjects only. With the self-check off the runner raises the note `unchecked` and skips the comparison, as before; an `Exempt` pass has nothing to compare and no note.
- **Pass description.** `PassMeta` is built in a `const` with `new` and the `with_*` methods, so a new field cannot be skipped. It holds the id (which is also the metric name: `synth.regcorr.*` keeps its name), the IR, the parts read and written (the facts that name them), the knobs, the codes, the metrics, the phases, the facts, the explicit option table (an option name and the full name of one semantic knob), `after` (the passes whose results it consumes), `hostable`, the check and the units (`Whole` or `PerUnit`). Each pass type has its `META`.
- **Facts of a command are derived.** `CommandMeta` carries a prologue and an epilogue (the facts of the body of the command before its first pass and after its last one). `walk` adds up the prologue, the facts of the passes in order and the epilogue: a fact that a part needs and no earlier part provided is required, a fact stays provided until a part breaks it, a fact a part breaks is broken unless a later part makes it again. The result must equal the facts the command declares (`APP0046`), so the two sources cannot drift. `synth.elaborate` provides `word` in its prologue, before `take_controls`.
- **A pass without a check says why.** `Exempt` with an empty reason is refused (`APP0049`), so a pass that forgot its check cannot pass unseen.
- **Registry checks.** `crates/sc-app/src/passes.rs` lists the default pipeline of each command that runs passes, and `Registry::finish` checks it against the command, one code per case: a pass knob outside the knob namespaces of the command (`APP0038`), a pass code that the command does not list (`APP0039`), a pass phase the command does not list (`APP0040`), a part written that the contract does not cover (`APP0041`), an option named twice (`APP0042`), an option on a knob that is unknown or that the pass does not declare (`APP0043`), on a knob that is not semantic or is a `run.*` or `diag.*` knob (`APP0044`), or on a knob that another command replays (`APP0045`), facts that differ from the contract (`APP0046`) a knob of the check that the pass does not declare (`APP0047`), a part that requires a fact an earlier part broke (`APP0048`), a pass without a check and without a reason (`APP0049`), a pass id that is not a lower case name (`APP0050`) or is in a pipeline twice (`APP0051`) and a pass placed before a pass it consumes (`APP0052`). The codes the runner raises for the subject of the passes must be in the diagnostics of the command too (`APP0039`).

## Pipelines in flow files

A step may name the passes of its command in the `pipeline` key, as text in the style of the pass pipelines of MLIR [@mlir-passes]: `bit(hold_constants,regcorr,remove_unread)`, with options in braces and nests `scopes(...)` for passes that work per unit. The grammar and the canonical text are in `sc-pass` (`pipeline.rs`); the check against the registry is in `sc-app` (`pipeline.rs`).

- **One form, checked early.** `Flow::parse` checks the text with the registry: the grammar (`APP0109`, with the column), that the command runs a pipeline (`APP0110`), the anchor (`APP0111`), that each name is a pass (`APP0112`) of the IR of the anchor (`APP0113`) that the command runs (`APP0117`), the unit kinds of a nest (`APP0114`) and that a pass in a nest works per unit (`APP0115`), the options (`APP0116`, and the knob's own `API0004` for a value), a pass named twice (`APP0118`), the `after` order (`APP0119`) and the facts (`APP0124`). `resolve` checks what needs the knob values: a pass named while its enable knob is off (`APP0120`), a pass left out while its enable knob is on (`APP0121`) and a `--set` of a knob that an option of the step sets (`APP0122`). The enable knob (`PassMeta::gate`) stays the one source that `synth.check` reads to replay the pass, so a pipeline never changes what is replayed. The check at registration adds that no pass id is an anchor or a unit kind (`APP0053`).
- **Options are local knobs.** An option names the knob through the option table of the pass; a knob of the replayed set cannot be in the table (`APP0045`). The command takes the values of a pass from `Env::pass_knobs`: the step's values with the options set and marked as given, for that pass only. The overlay records which options were read (`KnobValues::unread`); an option that its pass did not read fails the step (`APP0123`). Precedence is option, then step table, then flow table.
- **The step key.** A step with a `pipeline` key has a field `pipeline` in its key (`config.rs::step_key_bytes`) with the canonical text, printed from the checked knob values: no spaces, options sorted by name, floats exact with `-0.0` as `0.0`, arrays in the order given. A step without the key has no field, so every existing flow keeps its hashes. A step that spells out the default pipeline has another hash than one without the key, because the default may change with the build and the explicit text still names what ran. `config.lock` and the `step_begin` event name the pipeline only when it differs from the default.
- **Namespaces and facts.** The knob namespaces of a step are those of its command and of the passes of its pipeline; for the default pipeline they equal the command's (a test per command). The facts of a step with a pipeline are the walk over the prologue of the command, the passes named and the epilogue (`contract.rs::metas`, which serves the checks of `prepare`, the save and every other question of the contracts); a step without it has the declared facts, which `APP0046` ties to the walk of the default pipeline.
- **Running.** The command reads `Env::pipeline_plan` (the plan of the step, or the default order) and runs the passes it names. `synth.elaborate` runs the named passes in order. `synth.remove_unread` and `synth.clock_gate` keep the order that `after` fixes and skip a pass the pipeline leaves out. No pass is hostable yet: the generic commands `pass.word`, `pass.bit`, `pass.netlist` and `pass.placed` come with the first pass whose command frame has no side effect of its own.

The seven passes that run through it are `take_controls`, `narrow_divisions` and `share_comparators` (Word IR, `synth.elaborate`), `hold_constants`, `regcorr` and `remove_unread` (Bit IR, `synth.remove_unread`) and `clock_gate` (Bit IR, `synth.clock_gate`). `synth.lower`, `synth.logic_opt`, `synth.map` and the other commands keep their own bodies.

## Evidence

- The runner is the one that every synthesis pass used before, with the same order of steps, the same codes, metric names and order, the same work charge and the same restore on any error. `cargo xtask bench corpus identity` compares the digests of the checkpoints, the events, the metrics and the written files of the front flows of `ibex.minimal`, `cvfpu.fp32_fma` and `serial_link.default` at 1 and 8 threads before and after the move (same commit of main as base): they are equal. The only digest that differs is the step key of the steps from `synth.lower` on, because the one-value knobs `map.cost_model`, `datapath.default_adder` and `datapath.default_multiplier` left the knob table, and a step key holds every semantic knob of the namespaces its command declares. The CPU time and the peak resident set at 1 and 8 threads are within the noise of one back-to-back run on each side (ibex.minimal at 8 threads: 675 and 591 CPU s, 1407 and 1396 MiB).
- Tests in `sc-pass` (`tests/it/run.rs`) run the runner on a toy subject: the order and the codes, the metrics, the restore on every failure, the budget and the cancel, the self-check off and an exempt pass. `tests/it/facts.rs` pins the walk. Tests in `sc-app` (`passes.rs`) raise each registry code from a pass description that differs from the real one in one field.

## Crates checked

No maintained Rust crate is a pass manager for IRs that a project owns. The crates below were looked at (crates.io, 2026-11-26) and none is used.

| Crate | Release, licence | Why not |
|---|---|---|
| `egg` | 0.11.0, 2025-12-04, MIT | A serial e-graph whose memory grows with saturation; it is no driver. It can run later as the rewriter of one window if a measurement shows a gain |
| `egglog` | 3.0.0, 2026-08-19, MIT | As `egg` |
| `salsa` | 0.28.6, 2026-11-22, Apache-2.0 OR MIT | Its revision model owns fine-grained inputs. Ours are copy-on-write tables with a change log; the idea of keys and revisions is kept as epochs |
| `pliron` | 0.20.0, 2026-10-17, Apache-2.0 | It would replace the IRs by a generic operation graph, which costs memory and speed at millions of gates; its API is not stable |
| `melior` | MLIR C API bindings | It needs a C++ toolchain and gives the IR of MLIR, not ours |

The structure follows the pass manager of MLIR [@mlir-passes; @lattner21]: a pass with a static description and options, statistics as metrics and a verifier after each pass. It differs where our IRs differ: they are columnar and specific to a domain, a pass edits a working value and the command commits once, and the result is the same at any thread count.

## What would change it

- A measurement that the clone of the input is a cost that matters on a large design: the subject then tells the runner which part it touched, and the clone shrinks to that part.
- A pass that cannot state its check as one of the three kinds: a fourth kind with its own proof duty, never a pass that skips the check without a stated reason.

## Extension points

| Point | Today | Interface |
|---|---|---|
| IR of a pass | Word IR and Bit IR | `Subject` on a newtype in the crate that owns the IR |
| Check of a result | simulation, proof, claims, none | `CheckKind` and `Check<S>` |
| Pass options in a flow file | `synth.clock_gate` has four; the other passes have none | `PassMeta::options` and `Env::pass_knobs` |
| Pipeline of a step | `synth.elaborate`, `synth.remove_unread`, `synth.clock_gate` | the default pipeline in `sc-app` `passes.rs` |
| Parallel work by unit | all passes work on the whole subject | `Units::PerUnit` |
