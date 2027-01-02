---
title: craft-pass
description: The contract of a pass and the runner that runs it.
---

Layer 2.

`craft-pass` owns what every pass inside a command shares:

- `Subject`: the IR side of a pass (verifier, size metrics, work, codes, self-check knobs), implemented on a newtype in the crate that owns the IR,
- `Pass`, `Check` and `run_pass`: the one runner, which verifies the input and the whole result, checks the result against the input, records the metrics and puts the input back on any error,
- `PassMeta` and `CheckKind`: the static description of a pass and the kind of its check,
- `walk`: the facts of a command from its prologue, its passes and its epilogue,

It depends on `craft-api`, `craft-core`, `craft-db` and `craft-kernel`. The design is on [Pass infrastructure](/design/platform/pass-infrastructure/).
