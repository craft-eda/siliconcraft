---
title: Frontend and synthesis
description: From RTL to the Word IR, the Bit IR, and the reference flow for comparison.
---

This group covers how RTL becomes a circuit. A separate process elaborates the sources, the lowering turns the result into the Word IR, and the Bit IR is the bit-level circuit that the synthesis passes work on. `lower` stage converts the Word IR into the Bit IR, `dce` stage removes the registers that nothing reads and `logic_opt` stage optimises it. `clock_gating` stage puts clock gates in front of registers that share an enable. The reference synthesis and the pinned designs give the benchmarks something to compare with.

```mermaid
flowchart LR
  src["RTL sources"] -->|"read"| rtl["rtl extension"]
  rtl -->|"elaborate"| wk["Elaboration worker"]
  wk -->|"slang exchange"| low["RTL lowering"]
  low --> word["Word IR"]
  word -->|"lower"| bit["Bit IR"]
  bit -->|"dce"| bit2["Bit IR, unread registers removed"]
  bit2 -->|"logic_opt"| opt["Bit IR, optimised"]
  bit2 -->|"clock_gating"| gated["Bit IR, clock gates"]
  sat["SAT solving"] -.->|"equivalence, sweeping"| bit
  src --> pin["Pinned designs"]
  pin --> eq["Equivalence sign-off"]
  src --> eq
```

## Pages, in reading order

1. [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/): the two commands, the worker and the exchange.
2. [RTL lowering](/design/frontend-and-synthesis/rtl-lowering/): how expressions, modules, instances and procedures lower.
3. [Word IR](/design/frontend-and-synthesis/word-ir/): the word-level circuit.
4. [Bit IR](/design/frontend-and-synthesis/bit-ir/): the 2-state bit-level circuit.
5. [Pinned designs](/design/frontend-and-synthesis/pinned-designs/): the gate-level designs that the benchmark gates run on.
6. [Corpus and harness](/benchmarks/corpus-method/): the rtl-bench benchmark suite, its targets and how runs are measured and recorded.
7. [Equivalence](/design/frontend-and-synthesis/equivalence/): the external checker that decides whether a netlist equals its RTL.
8. [Technology mapping](/design/frontend-and-synthesis/technology-mapping/): the usable library cells by NPN class, and `dont_use`.
9. [Bit lowering](/design/frontend-and-synthesis/bit-lowering/): the lowering of the Word IR to the Bit IR, and its self-check.
10. [Logic optimisation](/design/frontend-and-synthesis/logic-optimisation/): the script of whole-body passes, its freezing rules and its measurements.
11. [Unread registers](/design/frontend-and-synthesis/unread-registers/): the removal of registers that nothing reads, its self-check and how `synth.check` accounts for it.
12. [Timing-driven synthesis](/design/frontend-and-synthesis/timing-driven/): slack and wire models, mapping with timing, sizing and buffering, logic and datapath by slack, their verification and extension points.
13. [Clock gating](/design/frontend-and-synthesis/clock-gating/): the step that puts clock gates in front of registers that share an enable, its self-check and its classes.
14. [Simulation kernel](/design/frontend-and-synthesis/simulation-kernel/): the bit-parallel evaluation that the self-checks and the replay of a trace share.
15. [Scan insertion](/design/frontend-and-synthesis/scan-insertion/): the scan chain record and the scan rule check.
16. [Word IR optimisation](/design/frontend-and-synthesis/word-optimisation/): the passes that rewrite the Word IR before it is frozen, starting with value numbering.
17. [Structural hashing](/design/frontend-and-synthesis/structural-hashing/): merging equal gates, folding, XOR recovery and the roles of the datapath regions on the stored body of the Bit IR.
18. [Timer error at arithmetic nets](/design/frontend-and-synthesis/timer-error/): how far the first timer is from the placed timer at the operand and result nets of arithmetic regions, and the knob `datapath.timer_error`.
19. [BDD package](/design/frontend-and-synthesis/bdd/): the one BDD package, a port of the BDD core of CUDD, and the measurements that chose it.
20. [Lean export](/design/frontend-and-synthesis/lean-export/): the shallow embedding of the Word IR in Lean 4, what it trusts and what it refuses.
21. [Clock cell adapters](/design/frontend-and-synthesis/clock-cell-adapters/): the clock wrappers of the corpus designs as instances of library cells, how each is proved equal to its upstream module and what that does to area and timing.

The solver behind equivalence checks is on [SAT solving](/design/platform/sat-solving/).
