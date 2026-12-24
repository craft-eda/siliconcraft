---
title: Tools and UI
description: Command execution, persistent runs and native viewer architecture.
---

Commands declare what they need from a design. A flow checks those declarations and records execution in a persistent run. Terminal and native interfaces use the same command engine.

```mermaid
flowchart TD
  sc["Step contracts"] -->|"required, provided facts"| fl["Flows and step hashes"]
  fl -->|"steps"| run["Run directory"]
  run -->|"checkpoints, events"| resume["Resume"]
  run -->|"events.jsonl, stream.jsonl"| tui["Terminal UI"]
  fl -->|"step hash"| ck["Checkpoint store"]
```

## Pages, in reading order

1. [Step contracts](/design/tools-and-ui/step-contracts/): what a command requires, provides and invalidates.
2. [Flows and step hashes](/design/tools-and-ui/flows-and-step-hashes/): the flow tree and the step key.
3. [Run directory and resume](/design/tools-and-ui/run-directory-and-resume/): the files of a run and how it resumes.
4. [Command help](/design/tools-and-ui/command-help/): one source for `siliconcraft help`, `--help` and the command pages.
5. [Terminal UI](/design/tools-and-ui/terminal-ui/): run reporting on three channels, `siliconcraft run`, `siliconcraft watch`.
6. [Native workstation](/design/tools-and-ui/native-workstation/): the native workstation over a design served by `siliconcraft serve`.
7. [Persistent checked sessions](/design/tools-and-ui/persistent-sessions/): live execution, bounded replay, undo and redo, recovery.
8. [Benchmark charts](/design/tools-and-ui/benchmark-charts/): the chart library of the benchmark pages and how the pages degrade without JavaScript.
9. [Tile pyramid](/design/tools-and-ui/view-tiles/): the tile grid, the representation per level and layer, the tile encoding and the archive.
10. [View server](/design/tools-and-ui/view-server/): `siliconcraft serve`, its routes, limits, threading and discovery.
11. [Layer colours and fill patterns](/design/tools-and-ui/layer-colours/): the token set of the layout canvas, the generated scheme, patterns by routing direction and their colour-vision check.
12. [Design queries](/design/tools-and-ui/design-queries/): `design.find` and `design.object`, the object model, bounds and the alternatives.
13. [Documentation interface](/design/tools-and-ui/documentation/): typography, reading surfaces and navigation.
14. [Clock tree debugger](/design/tools-and-ui/clock-tree-debugger/): the clock tree timing diagram, the cut and its aggregates, and the clock tree layer on the canvas.
15. [DRC markers](/design/tools-and-ui/drc-markers/): the rule check of a served view as a job, its markers as objects of the design queries, and the marker and bin layers on the canvas.
16. [Hierarchy browser](/design/tools-and-ui/hierarchy-browser/): the recorded hierarchy as objects of the design queries, one index per content id, the colours as state of the view and the colour layer of the tiles.
17. [Workstation in the browser](/design/tools-and-ui/web-workstation/): the workstation over a static snapshot of a design, as plain files with no server.
