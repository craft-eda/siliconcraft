---
title: sc-cli
description: The sc command line.
---

Layer 5.

`sc-cli` owns the `sc` command line:

- the clap command tree, generated from the registry,
- output and exit codes,
- `sc explain`,
- the flow entry point (`sc flow run`).

It holds no engine or command logic. A command is added to the registry in [sc-app](/crates/sc-app/), and the CLI picks it up. The [command reference](/reference/sc/) is generated from the same registry.

Design pages: [flows and step hashes](/design/flows-and-step-hashes/) and [run directory and resume](/design/run-directory-and-resume/). To try it, see [Getting started](/guide/getting-started/).
