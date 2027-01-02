---
title: siliconcraft
description: The package of the siliconcraft program.
---

Layer 7.

`siliconcraft` is the package that releases build. It holds `main` and the calls `main` needs: the allocator, the build id and the worker manifest. The command line itself is in [craft-cli](/crates/craft-cli/), and the release archive is named after this package (`siliconcraft-<target>.tar.xz`).

Features: `tui` (default), `highlight`, `tracy` and `tracy-alloc`. The first two are the features of `craft-cli`, handed on; `tracy` and `tracy-alloc` are profiling and belong to the program, not to the library.
