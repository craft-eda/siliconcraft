---
title: Judging synthesis by endpoint group
description: The measurement bench corpus groups, which sizes a synthesised design with no wires and reports the achieved period of each endpoint group.
---

`cargo xtask bench corpus groups` is the measurement for a change of synthesis that works on one cone of a design. It does not replace the placed flow, which decides a default; it shows what the placed flow cannot show.

## Decision

**A change of one cone is judged in its own endpoint group, on a sized netlist with no wires.** Two figures are in use for a synthesis change, and both hide it:

- The worst slack at the end of synthesis is the slack of cells that are not sized yet. The sizing of the placed flow changes it by several hundred ps, and not by the same amount in every cone.
- The worst slack after the placed flow is one number, the slack of the slowest cone. A design with several cones of nearly the same length keeps that number when one of them gets faster.

**The run.** For each variant and clock period the command runs the corpus flow up to the placed pins (step `pins`: synthesis, floorplan, the first global placement, the pins), then one sizing run on the checkpoint of that step and `timing.report` with the slack of every endpoint:

```
checkpoint.load {<run>/<variant>/t<threads>/run-pins/checkpoints/pins.sckpt}
optimize -phases {design_rules rebuffer setup}
timing.report ... -endpoint_slacks setup
```

with the knobs of the flow run and `timing.wire = "none"`, `opt.restructure.enabled = false`, `opt.remap_timing.enabled = false` and `opt.recovery.enabled = false`. So the netlist is sized and buffered by the passes of the placed flow and no pass changes the structure of the logic or gives slack back for area. The phases are those of the preset of `optimize` for a placed design without `restructure` and `recovery`.

**Why a placement.** `optimize` requires a placed design: its buffers get a position, and a pin with no position is an error of the timer of the command (`TIM0401`). The command therefore runs the placement steps of the flow up to the pins and sets no wire model, so no delay depends on a position. The other choice, the sizing phases on an unplaced design, would need every pass of the command to take a design without positions; that is a change of the contract of `optimize` for the sake of a measurement.

**Groups.** An endpoint is in the group of its name without the pin, without every bit index, without the `_reg` of a sequential cell and without a trailing number: the bits of a register, the rows of a register file and the numbered clock gates are one group each, under the hierarchy name of the flattened design (`pulp::groups::group_of`). A port is in the group of its name.

**Several periods.** The slack of a group moves from one clock period to the next by more than a small change of synthesis moves it. The command takes `--period-ps` several times, runs each period in its own folder and reports for each group the median over the runs of the period less its worst slack (the achieved period of the group), with the least and the largest value. A change is judged by the median of its group against the range of the runs without it.

```mermaid
flowchart LR
  rtl["variant, kit, periods"] --> flow["corpus flow to the step pins"]
  flow --> size["optimize: design_rules, rebuffer, setup; no wires"]
  size --> slacks["timing.report: slack of every endpoint"]
  slacks --> groups["groups: worst slack, endpoints, violating, total"]
  groups --> median["several periods: median of period less slack"]
```

## Evidence

`ibex.minimal` on ASAP7, the five periods 693, 696, 700, 704 and 707 ps, 16 threads, the default knobs (`cargo xtask bench corpus groups --kit asap7 --variant ibex.minimal --period-ps 693 --period-ps 696 --period-ps 700 --period-ps 704 --period-ps 707`). The period less the worst slack, in ps:

| Period | End of synthesis (unsized, `OPT0082`) | Sized, worst group | Fetch address register | Cycle counter |
|---|---|---|---|---|
| 693 | 1477.1 | 1072.3 | 1007.7 | 1039.1 |
| 696 | 1501.3 | 1077.9 | 1024.5 | 1012.6 |
| 700 | 1501.3 | 1074.6 | 1027.1 | 1016.9 |
| 704 | 1467.8 | 1127.3 | 1020.9 | 1070.7 |
| 707 | 1494.4 | 1146.4 | 1028.3 | 1037.1 |

The first eight groups by the median of the five runs:

| Group | Median | Least | Largest |
|---|---|---|---|
| Register file (`g_rf_flops.rf_reg_q`) | 1077.9 | 1072.3 | 1146.4 |
| Intermediate value of the multiplier and divider (`imd_val_q`) | 1064.6 | 1029.2 | 1103.6 |
| Cycle counter (`mcycle_counter_i/counter_q`) | 1037.1 | 1012.6 | 1070.7 |
| Retired instruction counter (`minstret_counter_i/counter_q`) | 1032.5 | 1002.9 | 1066.6 |
| Stack offset of the compressed decoder (`cm_sp_offset_q`) | 1029.8 | 1014.9 | 1090.4 |
| Fetch address (`fetch_addr_q`) | 1024.5 | 1007.7 | 1028.3 |
| State of the compressed decoder (`cm_state_q`) | 1024.4 | 983.8 | 1093.7 |
| Machine status (`u_mstatus_csr/rdata_q`) | 1021.4 | 998.9 | 1040.8 |

- The sizing takes about 400 ps off the unsized figure, so the unsized figure says little about the sized design.
- Eight groups of three different cones (the multiplier into the register file, the control and status registers, the fetch address) end within 57 ps of each other, 5 % of the achieved period. A change that takes 50 ps off one of them moves the worst slack of the design by nothing.
- The range of a group over the five periods is 21 ps for the fetch address and 74 ps for the register file. A change smaller than the range of its group is not shown by this measurement.

## What would change it

- A sizing pass that takes a design with no positions: the placement steps leave the run.
- A group rule by name that puts two unrelated registers in one group on a design that matters (a trailing number is cut): the rule takes the register names from the design instead.
- A range of the groups over the periods that stays above the changes to be judged: more periods, or a sizing run that is less sensitive to the period.
