# sc-pass

## Purpose

Layer 2, see `xtask/layers.toml` (same-layer use of `sc-kernel`, for `Env` and `Job`). Owns the contract of a pass and the one runner that runs it:

- `run.rs`: `Subject` (the IR side: verifier, size metrics, whole-subject work, `SubjectCodes`, self-check knobs), `Pass`, `Check`, `Mismatch`, `run_pass` and `PassReport`. `run_pass` verifies the input, keeps it as a clone, runs the pass, verifies the whole result, checks it against the input, records the metrics and charges the work, and puts the input back on any error;
- `meta.rs`: `PassMeta` (built in a `const`: id, IR, parts read and written, knobs, option table, codes, metrics, phases, facts, `after`, `hostable`, check, units), `CheckKind` (`Output`, `Claims`, `Exempt`), `OutputBy`, `InPassRule`, `IrKind`, `Units`;
- `facts.rs`: `walk`, the facts of a command from its prologue, its passes and its epilogue;
- `analysis.rs`: the analysis manager, `Analyses` (one value per `Analysis` type for the life of a step; key: `Db::id`, generation, scope and every knob value, compared by value; stale when the epoch differs; `get` lends a `Synced` value to workers, `lease` moves it out for one `&mut` holder at a serial point and `give_back` returns it; `fail` drops what was leased or syncing; `Mark` and `Rollback` tie a point of the journal to the hooks of the leased values), and `take` and `put_back`, which move the manager between the environment of a step and a command. `codes.rs`: `PAS0001`, `PAS0002`.

The crate knows no IR and no diagnostic code of an IR. Subjects are newtypes in the crate that owns the IR (`sc-synth`: `WordSubject`, `BitSubject`). The default pipelines of the commands and the checks that tie them to a command are in `sc-app` (`passes.rs`). Design page: `design/platform/pass-infrastructure.md`.

Depends on `sc-api`, `sc-core`, `sc-db` and `sc-kernel`. Test: `nix develop -c cargo nextest run -p sc-pass`.

## Invariants

- The input of a pass is the clone the runner keeps, never the journal of the database.
- The whole subject is verified, and the work charge is the whole subject, before and after, and again for each pattern of the check.
- On any error the subject is as it was before the call.
- The metrics of a pass are `<prefix>.<pass>.*`, with the prefix of the subject; the order of the metrics is fixed.
- A pass has no clock: the cost is in work units.
- A value of the manager is served only at the epoch of the database and for the key it was built with: database, generation, scope, every knob value and the digest of each file the analysis reads that is no part of the database (`Analysis::inputs`; a changed or missing file is another key). A sync that returns `Synced` must leave the value at that epoch (`PAS0002`). A value that is leased or half synced is never served; asking for it is a bug (a debug build panics, a release build returns `PAS0001`). Nothing crosses a step (`end_step`), and the manager emits no metric and charges no work: the commands charge as before.
- A value that its writer patches (the gate lists of `EngineState`) never syncs from the log: its `sync` says `Rebuild`, its `current` also compares what it carries besides the epoch, and `settle` gives it the epoch when the lease comes back.
- A check kind states what the check does; the runner does not change a verdict by kind. An open output of an `Output` check is a note or warning that the check raises itself; a `Claims` check fails on an open or refuted claim.

## Recurring mistakes

- Do not put a code of an IR in this crate. The subject names it.
- Do not read a knob here. The subject reads its self-check knobs.
- A new field of `PassMeta` needs a `with_*` method and a check in the registry (`sc-app` `passes.rs`) when its value must agree with the command.
