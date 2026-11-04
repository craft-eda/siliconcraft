---
title: Tools and UI
description: Command execution, persistent runs and native viewer architecture.
---

Commands declare what they need from a design. A flow checks those declarations and records execution in a persistent run. Terminal and native interfaces use the same command engine; the native viewer reads immutable publications through a separate view protocol.

```mermaid
flowchart TD
  sc["Step contracts"] -->|"required, provided facts"| fl["Flows and step hashes"]
  fl -->|"steps"| run["Run directory"]
  run -->|"checkpoints, events"| resume["Resume"]
  run -->|"events.jsonl, live.jsonl"| tui["Terminal UI"]
  fl -->|"step hash"| ck["Checkpoint store"]
```

## Pages, in reading order

1. [Step contracts](/design/tools-and-ui/step-contracts/): what a command requires, provides and invalidates.
2. [Flows and step hashes](/design/tools-and-ui/flows-and-step-hashes/): the flow tree and the step key.
3. [Run directory and resume](/design/tools-and-ui/run-directory-and-resume/): the files of a run and how it resumes.
4. [Command help](/design/tools-and-ui/command-help/): one source for `sc help`, `--help` and the command pages.
5. [Terminal UI](/design/tools-and-ui/terminal-ui/): run reporting on three channels, `sc run`, `sc watch`.
6. [Native workstation](/design/tools-and-ui/native-workstation/): component responsibilities, local sessions, tile caching and interaction.
7. [View protocol](/design/tools-and-ui/view-protocol/): bounded wire types, exact view identities and snapshot leases.
8. [View transport](/design/tools-and-ui/view-transport/): checkpoint serving, discovery and connections.
9. [View geometry](/design/tools-and-ui/view-geometry/): real geometry, spatial accounting and bounded tile queries.
10. [Benchmark charts](/design/tools-and-ui/benchmark-charts/): the chart library of the benchmark pages and how the pages degrade without JavaScript.
11. [Documentation interface](/design/tools-and-ui/documentation/): typography, reading surfaces and navigation.
