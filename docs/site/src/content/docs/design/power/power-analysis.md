---
title: Power analysis
description: Leakage, internal and switching power per instance, from library power data and the activity of the nets, and how it compares with the reference tool.
---

## Decision

`power.report` gives the leakage, internal and switching power of each instance of a library cell for one scenario, and the sums by group. The library supplies the power data, the timer supplies the slews and loads, and a static analysis supplies the activity of every net: a transition density and a signal probability, found for independent inputs, or one value for every net (a uniform activity). The code is the crate `sc-power`; the command is in `sc-app`.

```mermaid
flowchart TD
  lib["Compiled library: leakage, energy tables, supply voltage"] --> pow["Power per instance"]
  sdc["Constraints: clocks, case analysis"] --> act["Activity of every net"]
  user["Defaults and user values"] --> act
  act --> pow
  tim["Timer: slews and loads"] --> pow
  pow --> grp["Totals by group, per-instance rows"]
```

The sections follow the data: what the library gives, what the activity rules are, how the register feedback is solved, how the power of an instance is made, where the result differs from the reference tool, and what the correlation measures.

## The library data

The Liberty reader keeps `nom_voltage`, `cell_leakage_power`, the `leakage_power` groups (`value`, `when`, `related_pg_pin`) and the `internal_power` groups of the pins (`related_pin`, `when`, `related_pg_pin` and the `rise_power`, `fall_power` and `power` tables). The library build compiles them [@liberty-rm, p. 301; @liberty-ug1, p. 304].

- **Units.** Power is in nW, energy in fJ, time in ps, capacitance in fF and voltage in V. An energy in fJ times a density in transitions per ns is a power in uW. The energy unit is the capacitance unit, with its multiplier, times the voltage unit squared [@liberty-ug1, p. 331]; the reference tool reads it the same way.
- **Rails.** A group names its supply pin with `related_pg_pin`. The groups of different pins add up [@liberty-rm, p. 301; @liberty-rm, p. 304; @liberty-ug1, p. 308], and every rule below is applied per pin.
- **Voltage.** The switching power uses `nom_voltage` of the library. A library without it is the error `PWR0017`; no voltage is assumed. The reference tool takes the voltage of the operating conditions when the library has them; the two are the same for the library of the correlation.
- **Tables.** An energy table is read at the slew of the related pin and the load of the output [@liberty-rm, p. 317]. A table with a missing edge counts 0 for that edge and the build warns (`LB0123`), as the reference says both edges are required [@liberty-rm, p. 306; @liberty-ug1, p. 330; @liberty-ug1, p. 333].
- **Leakage.** A state that no `leakage_power` group covers takes `cell_leakage_power`, or the library default when the cell has none [@liberty-ug1, p. 304; @liberty-ug1, p. 307]. Conditions of one pin must be exclusive [@liberty-ug1, p. 306]; the build warns of an overlap and the first group in file order wins. Groups with a `mode` are skipped and counted.
- **Cells without Liberty data**, such as fill and tap cells, have no power. One note counts them (`PWR0025`).

What would change this: a library that gives power per operating condition (voltage per corner), which would replace `nom_voltage` by the voltage of the scenario.

## Activity

The activity of a net is its transition density $D$ in toggles per ns and its probability $P$ of being 1. All inputs of a cell function are taken as independent. The density of a combinational output is the sum over the inputs $x_i$ of the probability of the Boolean difference times the density of the input:

$$
D(y) = \sum_i P\!\left(\frac{\partial y}{\partial x_i}\right) D(x_i)
$$

This is Najm's transition density [@najm-transition-density]. A function of more than 12 variables takes the default and a note (`PWR0003`).

**Input default.** An input port with no value of its own toggles 0.1 times per cycle of the fastest clock, with duty 0.5 (`power.input_activity`, `power.input_duty`). This is the convention of the reference tool [@opensta-commands], not of the literature. The academic convention is random inputs, which are 1 half of the time and toggle 0.5 times per cycle [@ghosh-switching-activity, Sec. 4.2]. With no clock defined the default density is 0, as the reference tool documents, and a note says so (`PWR0006`). A note counts the nets that took a default (`PWR0001`).

**Clocks.** A clock source toggles twice per period with the duty of its waveform. Buffers, inverters and clock gates after the source follow from their functions.

**Output pins no net carries.** An output pin that the instance leaves out, or connects to nothing, gets the activity of the rule of its function, like any output pin. The cell still dissipates at its output, so the power takes its internal power at the load 0 and no switching power. A register with no connected output keeps its state, and an unconnected complemented output takes the complement.

**Uniform activity.** With `uniform`, every net takes one density and one probability and nothing is propagated. It is the counterpart of `set_power_activity -global` of the reference tool, which skips the propagation when it is set (`Power.cc` lines 906-907) and returns the global value for every pin that is not on the clock network (lines 1606 and 1639). The clock network keeps the activity of its clock in both tools. These parts are ours:

- a net with a user value in `activity` keeps it, since a given value is more specific than a general one (the reference tool ignores pin values when the global value is set);
- a net that is a constant of the timer (case analysis, tie cells and what they drive) stays a constant, since a constant does not toggle (the reference tool gives such nets the global value);
- with several clocks the nets of the clock network take the first clock of the constraints (the reference tool takes the clock it finds at the pin).

A note says the mode is on (`PWR0029`). Its use is to compare the power of the cells with no activity model in between.

**Registers.** A register output is not propagated through the flop as if it were combinational. With $a = P(\mathrm{next}=1 \mid q=0)$ and $b = P(\mathrm{next}=0 \mid q=1)$ from the next-state function, the state is a two-state chain under independence between captures. Its probability is $a/(a+b)$ and it changes at a capture with the probability $2ab/(a+b)$. The probability that the next state differs from the present state is the quantity of Ghosh, Devadas, Keutzer and White [@ghosh-switching-activity]. The system of state probabilities $P = F(P)$ is Monteiro and Devadas [@monteiro-devadas-sequential] and Tsui, Pedram and Despain [@tsui-pedram-despain-fsm], as summarised by Najm, Goel and Hajj [@najm-goel-hajj-sequential]; for one register it has a closed form, which the code uses. A plain D flop has $2p(1-p)$, an enable flop the enable probability times that. The density is the change probability times the capture rate, which is half the toggle rate of its clock. A data input that reads the register itself (a hold multiplexer, the inverter of a toggle flop) is looked through up to four levels of cells.

**Our own rules.** Four rules have no published source and are ours.

- *The bound.* The default input activity is not independent from cycle to cycle, so the closed form alone would overestimate slow data. The density of a register is at most $d_\mathrm{in} + P_\mathrm{self}\, f_\mathrm{capture}$. Here $d_\mathrm{in}$ is the density of the next-state function over its non-state inputs, and $P_\mathrm{self}$ is the probability of an input assignment that makes the register toggle by itself. It is $d_\mathrm{in}$ for a register that cannot toggle by itself, and there is no bound for a toggle flop.
- *The latch rule.* A latch passes the density of its data while it is open and catches up with the data of the closed phase at each opening: $d = \min(d_\mathrm{in} P(G) + c\, d_G/2,\ d_\mathrm{in} + P_\mathrm{self}\, d_G/2)$, with $c$ the change probability of the closed form and $d_G$ the density of the gate.
- *The clock gate rule.* A gate that latches its enable toggles its output with its clock while the enable is 1: the clock density times the probability of the enable or of the test enable. A latch-free gate takes the Boolean difference of the AND. A test enable that takes the input default keeps the gated clock running half the time, so a note counts such gates (`PWR0014`).
- *The condition rules.* A `when` condition is rewritten over input pins and the state before it is read: an output pin becomes its function, and the state `IQ` takes the probability of the register output net (`IQN` its complement). An input pin the design does not connect takes 0.5 (`PWR0026`). A condition of more than 12 variables is not evaluated (`PWR0022`).

Asynchronous clear and preset are not modelled, and a note counts the registers whose control takes the default (`PWR0024`). A net with a user activity has it, and its inputs are not followed.

The stop estimate of the solution below is ours too.

What would change these: a published sequential rule that handles the cycle-to-cycle correlation of slow inputs would replace the bound; a published latch rule would replace ours; vector or simulation input would replace the defaults.

## The solution of the register feedback

The nets form a graph with an arc from each net a net reads. Reads of the same cycle (the inputs of a combinational cell, the clock of a register or a gate) are forward arcs. Reads of the data of a register and the enable of a clock gate are back arcs. The strongly connected components of the whole graph hold the feedback through registers. The condensation is acyclic, so:

- A net on no cycle is evaluated once, after every net it reads.
- A component is solved by sweeps over its nets in the order of their forward levels. A forward read sees the value of the current sweep and a back read the value of the previous one.
- A sweep is event-driven. A net signals its readers when it is more than a sixteenth of the tolerance from the value it last signalled, so small changes add up until they signal.
- A register that reads its own component takes the value of its rule until it is seen to swing between two values. Then it takes the mean of the old and the new value, which has the same fixed points as the rule [@mann-mean-value].
- The sweeps stop when no net is left to evaluate, or when the estimated distance to the fixed point is at most 0.01 for every net. The estimate for a net is its last change $c$ times $r/(1-r)$, with $r$ the larger of the last two ratios of changes: the tail of a linearly converging sequence. It is our own rule, with no published source. A component that is not settled after `power.max_passes` sweeps is `PWR0004`, with its size and the estimate.

`power.max_passes` is 100. A sweep costs the nets that changed, not the design, so the routed reference design needs 60 sweeps under the strict estimate. The reference tool stops after 50 passes, and a pass there is a visit of every net, so the two numbers do not measure the same thing.

## Power of an instance

- **Leakage.** The states of a cell are the assignments of the variables its conditions name. Each state has the probability of its variables and takes the value of its group, as above. The result is the sum over the states, per rail.
- **Internal power of an output pin.** A group counts once per output transition, whatever the number of its related pins. The output density is split over the pairs of a group and a related pin in proportion to $d_r\, P(\mathrm{BD}_r \wedge \mathrm{when})$: the density of the related pin times the probability that it moves the output while the condition holds [@liberty-rm, p. 301; @liberty-rm, p. 304]. The energy of a pair is the mean of the rise and fall tables at the slew of the related pin and the output load. The mean is right: an output with density $D$ has $D/2$ rises and $D/2$ falls [@liberty-ug1, p. 336]. A pin with no timed slew takes the slew of the design-rule check, and a count says how many edges had none (`PWR0021`). A group without `related_pin` on an output counts once per transition at slew 0 [@liberty-ug1, p. 336] and is counted (`PWR0019`).
- **Internal power of an input pin.** The mean of its tables at the slew of the pin, times its density and the probability of its condition [@liberty-ug1, p. 314].
- **Switching power.** $\tfrac{1}{2} C V^2 D$ for each output pin, with $C$ the late load of its net from the timer, wire included [@liberty-ug1, p. 316].
- **Output pins no net carries.** Internal power at the load 0, from the activity of the pin (see Activity); no switching power.
- **Groups.** A macro block, an I/O pad, the clock network (every output pin of the cell is in it, so also a cell with no output), the registers (a cell with a sequential description, which a clock gate has) and the combinational cells, in this order. An output pin no net carries is in the clock network when an input pin its function reads is, or the clock pin of a clock gate that drives it; a register output reads no pin, so it is not.

The slews of the clock network come from the timer's clock times. An ideal clock has slew 0, as in the timer, and a note counts the uses (`PWR0027`).

## Differences from the reference tool

Each difference is a decision. The reference tool is OpenSTA 3.1.0; line numbers are those of `power/Power.cc` at that release.

| Topic | Here | Reference tool |
|---|---|---|
| Register output | closed form $2ab/(a+b)$ per capture, bounded by what can change its inputs | the density of the data function; when that is faster than half the clock, $2p(1-p)$ times the clock density, lines 1024-1058 (a maximum, twice the expectation); no bound by what can change the inputs. A hold loop through the register output is an input of the data function (lines 869-893), so the loop feeds its own density back, up to that cap |
| Latch | own rule, above | data density times the duty when the data is faster than half the clock, lines 1042-1051 |
| Clock gate | clock density times $P(\mathrm{en} \vee \mathrm{te})$ for a latching gate | $d_\mathrm{clk} p_\mathrm{en} + d_\mathrm{en} p_\mathrm{clk}$, the Boolean difference of an AND; ignores the test enable (lines 679-692, 766-788) |
| No clock | default density 0 and a note, as its documentation says | 0.1 per time unit (lines 915-917) |
| Case analysis | the constants of the timer (case analysis, tie cells and the logic they reach) have density 0 | not used by the activity: the propagation has no check for constants, and a root of the graph such as a tie output takes the input default (lines 952-966) |
| Density cap | none | a density is at most 1 over the smallest slew at the pin (lines 740-744) |
| Uniform activity | one value for every net; the clock network keeps its clock; a user value and a constant stay | `set_power_activity -global`: no propagation, every pin but the clock network takes the value, pin values and constants are ignored (lines 906-907, 1606, 1639) |
| Weight of a related pin | $d_r P(\mathrm{BD} \wedge \mathrm{when})$ | $P(\mathrm{BD})$, `when` ignored for a pin the function reads (lines 1393-1418) |
| Group with several related pins | one lookup per pin at its own slew | the same; the user guide weights one slew by the toggle rates [@liberty-ug1, p. 338] |
| Output group without `related_pin` | counted once per output transition | 0 W |
| Inout pin | output rule for groups with a related pin, input rule for the others | adds input power for any pin that can be an input (lines 1150-1157) |
| Overlapping leakage conditions | the first group wins, with a warning | the sum of the groups; the duty of a group of value 0 is left out of the rest (lines 1534-1564) |
| Ideal clock slew | 0 | the clock transition (lines 1231-1242) |
| Macro and pad | by LEF class | by Liberty attributes (line 445) |
| Voltage | `nom_voltage` | voltage of the operating conditions |
| Cells without Liberty | left out, counted | skipped |
| Activity solution | fixed point of the components, `power.max_passes` sweeps | breadth-first passes, at most 50 |

## Correlation against the reference tool

`cargo xtask bench timing-correlate --design ibex.minimal --power` (inside `nix develop .#ref`) runs both tools on the routed reference run of `ibex.minimal`: 39098 instances of the sky130 high-density library, the committed netlist, constraints and DEF, one clock of 13 ns. Our side stores the extracted networks (`route.extract`) and runs `power.report` with `timing.wire = none`. The reference tool reads the same netlist and constraints and our SPEF; with the SPEF of the reference extraction the default run changes by at most 0.15 percent. The groups are the reference tool's: sequential, combinational, clock, macro and pad. The registers are its sequential group. The design has no macro or pad. The test enable of the clock gate is named in one place, the constraints (`set_case_analysis 0`), which the timer reads as a constant; the reference tool ignores the test pin in its clock gate rule, so the two agree.

Three runs use the same netlist, constraints and networks and differ in the activity.

- **Uniform** (gated). Every net takes 0.01 toggles per ns and duty 0.5, with no propagation: `uniform` on our side, `set_power_activity -global` on the reference side. This checks the power of the cells alone: the library tables, the slews, the loads, the conditions and the groups.
- **Registers** (gated). The output of each of the 2053 connected flop outputs takes 0.01 toggles per ns and duty 0.5, the inputs take the default and the rest is propagated: `activity` on our side, `set_power_activity -pins` on the reference side. This adds the propagation through the combinational cells.
- **Default** (report only). Both tools take 0.1 toggles per cycle of the 13 ns clock and duty 0.5 at the inputs and propagate everything. This is the vectorless estimate.

### Uniform run

| Group | Part | Here | Reference | Difference |
|---|---|---|---|---|
| Clock network | leakage | 3.75 nW | 3.75 nW | +0.012 % |
| | internal | 3.800 mW | 3.802 mW | -0.06 % |
| | switching | 2.906 mW | 2.906 mW | 0.0000 % |
| Registers | leakage | 22.37 nW | 22.37 nW | -0.001 % |
| | internal | 6.615 mW | 6.619 mW | -0.05 % |
| | switching | 0.523 mW | 0.523 mW | 0.0000 % |
| Combinational | leakage | 32.11 nW | 32.10 nW | +0.007 % |
| | internal | 1.250 mW | 1.251 mW | -0.05 % |
| | switching | 3.440 mW | 3.462 mW | -0.66 % |
| Total | leakage | 58.23 nW | 58.22 nW | +0.008 % |
| | internal | 11.665 mW | 11.671 mW | -0.06 % |
| | switching | 6.868 mW | 6.891 mW | -0.33 % |
| | all | 18.533 mW | 18.563 mW | -0.16 % |

The cells agree: the switching power of the clock and register groups agrees to 1e-7, so the loads and the voltage are the same, and the leakage agrees to 0.012 %. Two differences remain.

- Combinational switching, -0.66 %. The 143 tie cells (`conb`) of the design are constants for us and carry no switching power. The reference tool gives their nets the uniform value. The run prints the switching of those cells in the reference tool, which equals the difference of the group (the tool prints both numbers).
- Internal power, 0.05 to 0.06 % low in each group. The loads and the activities are the same, so the cause is in the slews or in the table interpolation. This run does not isolate it.

### Registers run

| Group | Part | Here | Reference | Difference |
|---|---|---|---|---|
| Clock network | leakage | 3.75 nW | 3.75 nW | +0.008 % |
| | internal | 3.797 mW | 3.802 mW | -0.12 % |
| | switching | 2.904 mW | 2.906 mW | -0.06 % |
| Registers | leakage | 22.26 nW | 22.27 nW | -0.008 % |
| | internal | 6.640 mW | 6.647 mW | -0.11 % |
| | switching | 0.523 mW | 0.523 mW | 0.0000 % |
| Combinational | leakage | 32.37 nW | 32.37 nW | 0.0002 % |
| | internal | 6.175 mW | 6.074 mW | +1.66 % |
| | switching | 13.400 mW | 13.049 mW | +2.69 % |
| Total | leakage | 58.39 nW | 58.39 nW | -0.005 % |
| | internal | 16.612 mW | 16.523 mW | +0.54 % |
| | switching | 16.827 mW | 16.477 mW | +2.12 % |
| | all | 33.439 mW | 33.000 mW | +1.33 % |

With the register outputs equal, the registers and the leakage agree as in the uniform run. The combinational cells are higher here: 13481 propagated nets, density sum 729.7 toggles per ns here and 712.5 in the reference tool; 1392 nets differ by more than 0.1 %, 1273 of them higher here. The largest are nets of the multiplier array of the design, 4.24 toggles per ns here and 2.58 in the reference tool. The reference tool limits a density to 1 over the smallest slew at the pin, and we do not (see the table above). The run prints the three largest nets and the sums.

### Default run

| Group | Part | Here | Reference | Difference |
|---|---|---|---|---|
| Clock network | leakage | 3.75 nW | 3.75 nW | -0.02 % |
| | internal | 3.792 mW | 3.802 mW | -0.25 % |
| | switching | 2.900 mW | 2.906 mW | -0.2 % |
| Registers | leakage | 25.33 nW | 25.19 nW | +0.5 % |
| | internal | 6.278 mW | 8.437 mW | -25.6 % |
| | switching | 0.067 mW | 2.597 mW | -97.4 % |
| Combinational | leakage | 32.10 nW | 32.71 nW | -1.9 % |
| | internal | 0.877 mW | 8.882 mW | -90.1 % |
| | switching | 2.791 mW | 23.206 mW | -88.0 % |
| Total | leakage | 61.17 nW | 61.65 nW | -0.8 % |
| | internal | 10.948 mW | 21.121 mW | -48.2 % |
| | switching | 5.759 mW | 28.708 mW | -79.9 % |
| | all | 16.707 mW | 49.829 mW | -66.5 % |

The clock group agrees, including the clock load cells with no output connection, which carry internal power here since the output pins no net carries are evaluated. The registers and the combinational cells differ by far. The runs above show where it comes from: with the register outputs equal the two tools agree, so the difference is the activity of the register outputs. The leakage differs by 0.8 % in the default run and by 0.005 % in the registers run, so the whole leakage difference comes from the probabilities of the register outputs, which weight the states of the cells.

The run prints the density of the register outputs by class. The classes come from the netlist, not from names. For each flop the next-state function is composed with the cells that drive it, up to four levels, and a flop that holds (some input assignment gives the next state $q$ for both values of $q$, through a hold multiplexer outside the flop or inside it) is a register file flop when two of its inputs, after looking through buffers, are each read by 24 or more hold flops: the select of its word and the data of its bit. Other hold flops are enable flops, and the rest are plain flops. A complemented output is its own class. The 2053 outputs are in these classes:

| Class | Outputs | Here: mean, p50, p90 | Reference: mean, p50, p90 |
|---|---|---|---|
| Register file | 1136 | 0.00021, 0.00001, 0.00003 | 0.06076, 0.06937, 0.07291 |
| Other enable flops | 815 | 0.00192, 0.00000, 0.00588 | 0.03347, 0.03541, 0.07324 |
| Plain flops | 13 | 0.00830, 0.00396, 0.02386 | 0.02676, 0.02716, 0.06966 |
| Inverted outputs | 85 | 0.00248, 0.00005, 0.00810 | 0.03154, 0.03917, 0.06997 |
| Unclassified | 4 | 0.01642, 0.00017, 0.03836 | 0.05743, 0.04643, 0.07683 |
| All | 2053 | 0.00106 | 0.04849 |

Densities are in toggles per ns; one toggle per cycle is 0.0769. The rule finds 961 of the 992 flops that the design names `rf_reg_q_reg` (a cross-check the run prints; names do not classify) and 175 other flops, since the other register arrays of the design share their write data and enables the same way. The classes are an approximation of the register file, not an exact split.

The reference tool gives the register file class a mean density of 0.061, 0.79 toggles per cycle per output, and ours is 0.0002. The two rules explain it. The run evaluates both on one register file flop and one plain flop, from the activities each tool reported, and prints the inputs.

| Flop | Tool | Inputs | Rule | Rule value | Reported |
|---|---|---|---|---|---|
| Register file, `g_rf_flops[10].rf_reg_q_reg[0]` | Here | leaves: write data, density 0.00166, probability 0.959; word select, density 0.00036, probability 0.004; clock 0.1535 | $2ab/(a+b)$ with $a = 0.00017$, $b = 0.00402$, at the capture rate, bounded by $d_\mathrm{in} + P_\mathrm{self} f$ = 0.000035 | 0.000025 | 0.000025 |
| | Reference | data net density 0.07326, duty 0.094; clock 0.15385 | data density passed through | 0.07326 | 0.07165 |
| Plain, `core_busy_q_reg[0]` | Here | leaf density 0.01018, probability 0.968; clock 0.15385 | $2ab/(a+b)$ with $a = 0.968$, $b = 0.032$, bound 0.0102 | 0.004743 | 0.004739 |
| | Reference | data density 0.01739, duty 0.978; clock 0.15385 | data density passed through | 0.01739 | 0.01739 |

Each tool follows its own rule to within 2.2 %; the run fails beyond 5 %. The reference rule passes the data density through, and the data of a register file flop is a hold loop: its next-state function reads the flop's own output, so the density of the loop is an input of its own data, and the passes of the reference tool raise it until the cap of its rule. Its register file flops reach 0.0717 toggles per ns of at most 0.0769 (one toggle per cycle). Ours gives the flop the probability that it is written ($P(\mathrm{we})$ times $2p(1-p)$ per capture).

A bound by derivation, valid for any input sequence under the model both tools share (at most one change per capture): the register file has one write port, so at most 32 of its 992 flops change per cycle. The other 1061 register outputs change at most once per cycle each. The mean over the 2053 outputs is at most (32 + 1061) / 2053 = 0.53 changes per cycle, which is 0.041 toggles per ns. The reference tool's mean is 0.0485 toggles per ns, 0.63 per cycle, and ours is 0.0011, 0.014 per cycle. The reference tool is above the bound, so no input sequence gives its register activity. Neither tool is checked against a simulation, so the bound says which side is possible and not which side is right for a workload.

### Limits

The gate is the two runs. A limit is the largest absolute relative difference `(sc - reference) / reference` of one part of one group, at most 1.25 times the measured value or the floor of its part when that is larger (1e-4 for leakage, 1e-6 for the switching power of the clock and register groups in the uniform run), so a result too low fails as a result too high does (`bench/reference/timing.toml`). The rules of the register outputs are gated by the 5 % above. The default run is printed and not gated: the register rule is a decision, and the run shows its size.

The limits protect against a change that moves the result; they do not show that the result is right for a real workload. A comparison with simulated activity needs vector input.

## Serial parts and cost

The activity solution and the power evaluation run in parallel: the arcs, the levels, the components, the waves of a component, the instances and the sums. The results are the same at any thread count, and the tests compare them bit for bit at 1 and 8 threads. The serial parts are small beside the work:

- The Tarjan search on what is left of a component after the parallel trim and forward-backward steps, which is a part of the core of the largest component and grows with it.
- The copy of a finished component into the table of the design, once per component.
- The cut of a wave with fewer than 64 nets to evaluate, which is evaluated on the calling thread.
- The user values and the clock sources, a few entries.
- The copy of the lists of instances into the report: 32 bytes per instance, as large as the output.
- The setup of the power run: the pin table (12 bytes per cell pin), the library cell of each instance, and the slews of the design-rule check, which are parallel by level but store about 5 ms per level serially.

On `ibex.minimal` the activity solution takes 60 sweeps, 0.15 s at one thread and 0.08 s at 8 threads (efficiency 0.67, 8 percent of the wall time on one thread). A ring of 1.05 million nets in one component takes 2.0 s and 0.65 s, with 16 percent of the time on one thread, which is the serial setup. The power evaluation of `ibex.minimal` takes 0.03 s and 0.007 s at 8 threads once the timer is ready; 450000 instances take 0.71 s and 0.17 s. These come from the measure tests of `sc-power` on a host with a load average of 20 to 31, so they are for the order of magnitude. Peak memory is the sum of the per-net and per-pin tables above plus, per thread, the largest unit of work: a chunk of at most 512 cost units of a component, or one instance with its condition tables of at most 4096 rows.

## Revisit when

- A library with operating conditions per corner is used: the voltage comes from the scenario.
- Vector or simulation activity exists: the defaults and the register rules are checked against it, and the difference above is measured against simulation, not against the reference tool.
- A published rule for the correlation of slow inputs from cycle to cycle exists: it replaces the bound.
