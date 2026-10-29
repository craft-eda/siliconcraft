---
title: Tools and UI
description: Step contracts, flows, the run directory, command help, the interactive shell and the terminal dashboard.
---

This group covers how steps are chained and watched. Each command declares what it needs from a design; a flow is checked against those declarations; a run writes its directory and checkpoints; the shell and the dashboard are two ways to work with a run.

```mermaid
flowchart TD
  sc["Step contracts"] -->|"required, provided facts"| fl["Flows and step hashes"]
  fl -->|"steps"| run["Run directory"]
  run -->|"checkpoints, events"| resume["Resume"]
  run -->|"events.jsonl"| tui["Terminal dashboard"]
  fl -->|"step hash"| ck["Checkpoint store"]
  ck --> sh["Interactive shell"]
```

## Pages, in reading order

1. [Step contracts](/design/tools-and-ui/step-contracts/): what a command requires, provides and invalidates.
2. [Flows and step hashes](/design/tools-and-ui/flows-and-step-hashes/): the flow tree and the step key.
3. [Run directory and resume](/design/tools-and-ui/run-directory-and-resume/): the files of a run and how it resumes.
4. [Command help](/design/tools-and-ui/command-help/): one source for `sc help`, `--help` and the command pages.
5. [Interactive shell](/design/tools-and-ui/interactive-shell/): `sc shell` on a checkpoint-backed session.
6. [Terminal dashboard](/design/tools-and-ui/terminal-dashboard/): `sc watch` on a run.
7. [Native workstation](/design/tools-and-ui/native-workstation/): shared native chrome and fixture layout and timing views.
8. [View protocol](/design/tools-and-ui/view-protocol/): bounded wire types, exact view identities and snapshot leases.
9. [View geometry](/design/tools-and-ui/view-geometry/): real geometry, spatial accounting and bounded tile queries.
