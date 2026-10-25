---
title: Flows and step hashes
---

## Decision

A flow is a tree. Each step reads one input: the previous step's output, or the step named by `after`. File order is a valid run order. A disabled step is skipped and its children take its input.

The hash of a step covers:

- the hash of its input (a root step uses a fixed hash for "empty"),
- the schema version,
- the command and the step path,
- the canonical step key: the declared semantic knobs, `run.seed`, `diag.*`, the params, the hooks and the digests of the input files.

The declared semantic knobs are those in the namespaces that the command and its hook commands list. The step key is hashed as canonical JSON (sorted keys), so the order of keys in a flow file does not matter.

Input files are digested by content. A `.sclib` file is digested by its body digest, so a rebuild that gives the same library changes nothing. A file that an earlier enabled step declares as an output is not read. It enters the key as `step:<producer path>:<producer hash>`, because the hash of the producer already covers it. This holds whether or not the producer is selected, so a resumed run and the continuous run agree.

Not hashed: non-semantic knobs, the tool version and the paths of unchanged libraries.

`run.work_budget` is non-semantic. A budget only decides whether a step finishes (`KRN0002`); it never changes what a finished step outputs. A failed step stores no checkpoint, so commands must fail on an exhausted budget and never return a partial result.

`run.threads` is run-scoped, because a run has one thread pool. A step-level value is `APP0205`.

`config.lock` records the semantic knobs of the run, the identity (tool, architecture, instruction set level), the schema hash and, for each enabled step, its hash, knobs and input digests. `config.local` records the non-semantic knobs. The hash of the knob schema is the blake3 of the canonical JSON of all knob definitions in name order.

## Evidence

- Spec sections 5 and 7.4.
- `StepKey` has one `input` hash, so a step works on one database.
- Tests in `sc-app` (`config.rs`): `params_key_order_keeps_hash`, `unrelated_knob_keeps_step_hash`, `input_file_changes_hash`, `producer_rule`, `disabled_step_passes_input_through` and `sclib_input_uses_body_digest`. The knob schema hash is pinned by `schema_hash_golden`.

## Revisit when

- Hierarchical assembly needs a step that reads several designs (blocks into a top level).
- Best-of-N selection needs a step that compares several candidate runs.
- An engine should return its best result when the budget runs out.
- A step reads a file that is not a declared input.
