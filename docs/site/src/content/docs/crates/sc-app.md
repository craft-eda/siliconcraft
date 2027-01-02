---
title: sc-app
description: The command registry, sessions and the flow runner.
---

Layer 5.

`sc-app` owns:

- the concrete command registry, with the `io` commands (`io.read_bookshelf`, `io.write_bookshelf` and the Verilog commands) and the `synth` commands (`read`, `elaborate`, `lower` stage and `ties` stage) and the `equiv` command `equiv.frontend` with the shared knobs `equiv.*`,
- the app knobs,
- flows with their step hashes and contracts,
- the session and the flow runner,
- the step store and the run directory,
- the diagnostic sinks and the severity policy,
- the build id,
- the code tables (`codes::registered()` lists the codes of every crate that has codes),
- the section registry of the IR extensions (`bit`, `rtl`, `word`, `word.golden`).

Nothing here reads the command line; [craft-cli](/crates/craft-cli/) does. Codes use the prefix `APP`.

Features: `parquet` (default) is the `metrics.parquet` sink; `tracy` is profiling: Tracy zones named by the step path and `<step> › <phase>`, the other span fields as zone text, and a plot of the resident set at step and phase boundaries. Tracy runs on demand: nothing is recorded or buffered until a viewer connects, and buffering stops when it disconnects. Connect a 0.14.x viewer (the client is Tracy 0.14.1, protocol 82). The `siliconcraft` feature `tracy-alloc` adds a profile of every allocation (no call stacks); use it only with a viewer attached.

Overhead on the synthesis and placement flow of `ibex-small` (`bench/frontend/ibex.toml`) (dev profile, no viewer, host load average about 100 to 135, so wall times vary by 20 percent between identical runs): up to `map`, no feature 52 s and 51 s, `tracy` 39 s, `tracy-alloc` 42 s, peak RSS 240 to 410 MiB in all cases. Full flow: no feature 117 s and 367 MiB, `tracy` 141 s and 417 MiB.

Design pages: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/), [flows and step hashes](/design/tools-and-ui/flows-and-step-hashes/), [step contracts](/design/tools-and-ui/step-contracts/), [run directory and resume](/design/tools-and-ui/run-directory-and-resume/), [Bookshelf masters](/design/formats-and-io/bookshelf-masters/), [DEF import](/design/formats-and-io/def-import/).
