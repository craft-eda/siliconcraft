---
title: Tools and UI
description: Step contracts, flows, the run directory, command help, the terminal UI.
---

This group covers how steps are chained and watched. Each command declares what it needs from a design; a flow is checked against those declarations; a run writes its directory and checkpoints; the terminal UI is how a person works with a run.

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
6. [Native workstation](/design/tools-and-ui/native-workstation/): shared native chrome and fixture layout and timing views.
7. [View protocol](/design/tools-and-ui/view-protocol/): bounded wire types, exact view identities and snapshot leases.
8. [View geometry](/design/tools-and-ui/view-geometry/): real geometry, spatial accounting and bounded tile queries.
9. [Benchmark charts](/design/tools-and-ui/benchmark-charts/): the chart library of the benchmark pages and how the pages degrade without JavaScript.
10. [Documentation interface](/design/tools-and-ui/documentation/): typography, reading surfaces and navigation.
