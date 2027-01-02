---
title: craft-api
description: The typed interface shared by the registry and the command line.
---

Layer 0. It may use `craft-core`.

`craft-api` owns the typed interface shared by the registry and the CLI:

- `Command` and `CommandMeta`,
- diagnostics and `Code`,
- events,
- design facts,
- knob definitions and provenance,
- the JSON helpers.

It holds no command implementations and no registry table. The table is in [sc-app](/crates/sc-app/).

Design page: [step contracts](/design/tools-and-ui/step-contracts/).
