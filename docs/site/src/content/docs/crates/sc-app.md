---
title: sc-app
description: The command registry, sessions and the flow runner.
---

Layer 4.

`sc-app` owns:

- the concrete command registry, with the `io` commands (`io.read_bookshelf`, `io.write_bookshelf` and the Verilog commands) and the `synth` commands (`rtl.read`, `synth.elaborate`, `synth.lower` and `synth.insert_ties`),
- the app knobs,
- flows with their step hashes and contracts,
- the session and the flow runner,
- the step store and the run directory,
- the diagnostic sinks and the severity policy,
- the build id,
- the code tables (`codes::registered()` lists the codes of every crate that has codes),
- the section registry of the IR extensions (`bit`, `rtl`, `word`, `word.golden`).

Nothing here reads the command line; [sc-cli](/crates/sc-cli/) does. Codes use the prefix `APP`.

Features: `parquet` (default) is the `metrics.parquet` sink; `tracy` is profiling.

Design pages: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/), [flows and step hashes](/design/tools-and-ui/flows-and-step-hashes/), [step contracts](/design/tools-and-ui/step-contracts/), [run directory and resume](/design/tools-and-ui/run-directory-and-resume/), [Bookshelf masters](/design/formats-and-io/bookshelf-masters/), [DEF import](/design/formats-and-io/def-import/).
