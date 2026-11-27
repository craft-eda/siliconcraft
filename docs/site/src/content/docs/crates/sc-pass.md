---
title: sc-pass
description: The contract of a pass and the runner that runs it.
---

Layer 2.

`sc-pass` owns what every pass inside a command shares:

- `Subject`: the IR side of a pass (verifier, size metrics, work, codes, self-check knobs), implemented on a newtype in the crate that owns the IR,
- `Pass`, `Check` and `run_pass`: the one runner, which verifies the input and the whole result, checks the result against the input, records the metrics and puts the input back on any error,
- `PassMeta` and `CheckKind`: the static description of a pass and the kind of its check,
- `walk`: the facts of a command from its prologue, its passes and its epilogue,
- `Analyses`, `Analysis` and `Rollback`: the derived views of the database that a step keeps (a timer, the gate lists of a rewrite), with a key, an epoch, a lease for one holder and a hook that goes back with the journal.

It depends on `sc-api`, `sc-core`, `sc-db` and `sc-kernel`. The design is on [Pass infrastructure](/design/platform/pass-infrastructure/).
