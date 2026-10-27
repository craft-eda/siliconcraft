---
title: Flows and step hashes
---

## Decision

A flow is a tree. Each step reads one input: the previous step's output, or the step named by `after`. File order is a valid run order. A disabled step is skipped and passes its input through. The step contracts reject a flow where that leaves a later step without a fact it requires (see Step contracts).

The hash of a step covers:

- the hash of its input (a root step uses a fixed hash for "empty"),
- the schema version,
- the command and the step path,
- the canonical step key: the declared semantic knobs, `run.seed`, `diag.*`, the params, the hooks and the digests of the input files.

The declared semantic knobs are those in the namespaces that the command and its hook commands list. The step key is hashed as canonical JSON (sorted keys), so the order of keys in a flow file does not matter.

A command declares its input and output files as field paths into its params: `path` for a top-level param, `design.sdc` into an object, `libs[].path` for the `path` of every element of a list of objects. An optional object or list (`Option<Vec<Lib>>`) and a list of optional objects are walked the same way. The last field is a string, an optional string or a list of strings. Supported shapes below a top-level param are exactly: objects, lists of objects, and strings or lists of strings in them, to a depth of eight. A string behind a `$ref`, such as a newtype, is a string like any other. The registry checks that each declared path leads to such a field (`APP0012`), and that every string in the params, nested ones included, is an input, an output or a plain string (`APP0017` at the top level, `APP0018` inside objects and lists of objects). A param that holds a string below any other shape is refused with `APP0019`, so a file cannot be left out of the hash: a map (also a flattened one), a tuple, a list of lists, an enum with fields, a type that contains itself, a type nested deeper than eight levels, and a `serde_json::Value` (an open schema that can hold a file path; declaring it plain would be a claim the registry cannot check). The registry reports one error per command, in a fixed order: shapes (`APP0019`) first, then unclassified top-level strings (`APP0017`), then nested ones (`APP0018`), each in field order. A `serde_json::Value` as the whole params type is also `APP0019`. A closed enum is not a file, so naming one in `inputs` or `outputs` is `APP0012`. Enums without fields, including string enums, are a closed set of values that cannot be a file path, so they, numbers and booleans are ignored. A nested input enters the key as `<where>.<field path>`, for example `step.libs[].path`, with one digest per element in params order. An empty list gives an empty array, a missing or `null` list gives no entry, and the params are part of the key, so the order of elements is fixed by the flow file and a reorder changes the hash.

Input files are digested by content. A `.sclib` file enters the key as its body digest (`blake3:<hex>`, read from the file header), so a rebuild that gives the same library changes nothing. Any other file enters as the blake3 of its bytes.

A file that an enabled step on the input chain of the reader declares as an output is not read. It enters the key as `step:<producer path>:<producer hash>`, because the hash of the producer already covers it. The chain is the same whether or not the producer is selected, so a resumed run and the continuous run agree. If an enabled step on another branch declares the same output path, the flow is an error (`APP0303`): the file could hold either result.

A file that a step reads, as a plain input or as a file made by an earlier step, must not be written by the same step (at or after the reader) or by a later step on its chain (`APP0305`): the next run would read other content and get another hash.

Inside one step the commands run in this order: pre hooks, the step command, post hooks. A file that an earlier command of the step writes and a later one reads is not read; it enters the key as `self:<writer>`, where the writer is `step`, `pre<i>` or `post<i>`.

Not hashed: non-semantic knobs and the tool version. A file path is a param, so it is hashed: moving a library to another path changes the hash of the step, even when the content is the same.

`run.work_budget` is non-semantic. A budget only decides whether a step finishes (`KRN0002`); it never changes what a finished step outputs. A failed step stores no checkpoint, so commands must fail on an exhausted budget and never return a partial result.

`run.threads` is run-scoped, because a run has one thread pool. A step-level value is `APP0205`.

`config.lock` records the semantic knobs of the run, the identity (tool, architecture, instruction set level and worker pins: name to `<version> blake3:<hex>`, empty without a manifest), the schema hash and, for each enabled step, its hash, knobs and input digests. `config.local` records the non-semantic knobs. The hash of the knob schema is the blake3 of the canonical JSON of all knob definitions in name order.

A command that only stores a directory name (`rtl.read` `include_dirs` and `roots`) declares it as a plain string: the string is in the key, the files under it are not, because the command does not read them. A file that a command reads must be a declared input. `rtl.read` reads exactly its `sources` and `headers`, so those are inputs (see RTL frontend).

## Evidence

- Spec sections 5 and 7.4.
- `StepKey` has one `input` hash, so a step works on one database.
- Tests in `sc-app` (`config.rs`): `params_key_order_keeps_hash`, `unrelated_knob_keeps_step_hash`, `input_file_changes_hash`, `nested_input_files_change_hash`, `nested_output_is_seen_by_the_producer_rule`, `producer_rule`, `disabled_step_passes_input_through` and `sclib_input_uses_body_digest`. The knob schema hash is pinned by `schema_hash_golden`.

## Revisit when

- Hierarchical assembly needs a step that reads several designs (blocks into a top level).
- Best-of-N selection needs a step that compares several candidate runs.
- An engine should return its best result when the budget runs out.
- A step reads a file that is not a declared input.
- Overwriting a produced file outside the flow must be detected. Produced inputs are trusted by recipe (the hash of the producer), not checked by content, so such a change is not seen.
