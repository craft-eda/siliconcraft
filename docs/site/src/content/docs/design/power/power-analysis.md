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

**Source of an activity.** Every net has a source: `default`, `clock`, `propagated`, `user`, `uniform` (the one value of the uniform mode) or `constant` (a tie cell, case analysis and the logic they reach: density 0). The share note (`PWR0001`), `activity_share` and the file of `nets_out` report them, and the uniform note counts the nets by source.

**Output pins no net carries.** An output pin that the instance leaves out, or connects to nothing, gets the activity of the rule of its function, like any output pin. The cell still dissipates at its output, so the power takes its internal power at the load 0 and no switching power. A register with no connected output keeps its state, and an unconnected complemented output takes the complement.

**Uniform activity.** With `uniform`, every net takes one density and one probability and nothing is propagated. It is the counterpart of `set_power_activity -global` of the reference tool, which skips the propagation when it is set (`Power.cc` lines 906-907) and returns the global value for every pin that is not on the clock network (lines 1606 and 1639). The clock network keeps the activity of its clock in both tools. These parts are ours:

- a net with a user value in `activity` keeps it, since a given value is more specific than a general one (the reference tool ignores pin values when the global value is set);
- a net that is a constant of the timer (case analysis, tie cells and what they drive) stays a constant, since a constant does not toggle (the reference tool gives such nets the global value);
- nothing else differs for the clock network: a net of it takes the fastest clock that reaches its driver, which is the clock the reference tool finds at the pin (`findClk`, lines 1590-1604 and 1683-1697), so a design with several clocks or a generated clock gets each tree at its own density.

A note says the mode is on and how many nets took the value (`PWR0029`); a value that is not valid is `PWR0030`. Its use is to compare the power of the cells with no activity model in between.

**Registers.** A register output is not propagated through the flop as if it were combinational. With $a = P(\mathrm{next}=1 \mid q=0)$ and $b = P(\mathrm{next}=0 \mid q=1)$ from the next-state function, the state is a two-state chain under independence between captures. Its probability is $a/(a+b)$ and it changes at a capture with the probability $2ab/(a+b)$. The probability that the next state differs from the present state is the quantity of Ghosh, Devadas, Keutzer and White [@ghosh-switching-activity]. The system of state probabilities $P = F(P)$ is Monteiro and Devadas [@monteiro-devadas-sequential] and Tsui, Pedram and Despain [@tsui-pedram-despain-fsm], as summarised by Najm, Goel and Hajj [@najm-goel-hajj-sequential]; for one register it has a closed form, which the code uses. A plain D flop has $2p(1-p)$, an enable flop the enable probability times that. The density is the change probability times the capture rate, which is half the toggle rate of its clock. A data input that reads the register itself (a hold multiplexer, the inverter of a toggle flop) is looked through up to four levels of cells.

**Our own rules.** Four rules have no published source and are ours.

- *The bound.* The default input activity is not independent from cycle to cycle, so the closed form alone would overestimate slow data. The density of a register is at most $d_\mathrm{in} + P_\mathrm{self}\, f_\mathrm{capture}$. Here $d_\mathrm{in}$ is the density of the next-state function over its non-state inputs, and $P_\mathrm{self}$ is the probability of an input assignment that makes the register toggle by itself. It is $d_\mathrm{in}$ for a register that cannot toggle by itself, and there is no bound for a toggle flop.
- *The latch rule.* A latch passes the density of its data while it is open and catches up with the data of the closed phase at each opening: $d = \min(d_\mathrm{in} P(G) + c\, d_G/2,\ d_\mathrm{in} + P_\mathrm{self}\, d_G/2)$, with $c$ the change probability of the closed form and $d_G$ the density of the gate.
- *The clock gate rule.* A gate that latches its enable toggles its output with its clock while the enable is 1: the clock density times the probability of the enable or of the test enable. A latch-free gate takes the Boolean difference of the AND. A test enable that takes the input default keeps the gated clock running half the time, so a note counts such gates (`PWR0014`).
- *The condition rules.* A `when` condition is rewritten over input pins and the state before it is read: an output pin becomes its function, and the state `IQ` takes the probability of the register output net (`IQN` its complement). An input pin the design does not connect takes 0.5 (`PWR0026`). A condition of more than 12 variables is not evaluated (`PWR0022`).

Asynchronous clear and preset are not modelled, and a note counts the registers whose control takes the default (`PWR0024`). A net with a user activity has it, and its inputs are not followed.

The stop estimate of the solution below is ours too.

What would change these: a published sequential rule that handles the cycle-to-cycle correlation of slow inputs would replace the bound; a published latch rule would replace ours; vector or simulation input would replace the defaults.

## Activity from a SAIF file

**Decision.** `io.read_saif` reads the activity of a gate-level simulation and stores it by net name. `power.report` uses it for the nets it matched (source `annotated`) and propagates the rest from them, seeded like the values of `activity`. The reader is the crate `sc-saif`, the match and the stored annotation are in `sc-power` (`saif.rs`), the command is in `sc-app`. No external crate reads SAIF; see the SAIF reader design page.

**Match.** Every entry of the file and every net of the top module ends in exactly one class, each counted with its first names and its own code (`PWR0031` to `PWR0041`). The `scope` is the instance of the file that is the top of the netlist. An entry under it is matched by the first rule that finds a net: the name as the netlist writes it, the same name with the divider of the file replaced, the name with its escapes removed, `base[index]` as a bit of a bus, and a `PORT` entry of the scope instance as the net of the port of that name. An entry below the scope that is a `PORT`, or a net of an instance of the netlist, is a cell internal: the netlist has no net of it. The first entry of the file for a net owns it; later ones are duplicates. A net with no entry, or with an entry that is not used, takes propagation. Which entry wins is a rule of ours, stated here and in the output.

**Values.** The density is $D = \mathrm{TC} / (\mathrm{DURATION} \cdot \mathrm{TIMESCALE})$ in toggles per ns, and the probability is $P = \mathrm{T1} / (\mathrm{T0} + \mathrm{T1})$, the share of the time with a known value. `TX` and `TZ` time is counted and reported (`PWR0042`), not hidden. `IG` and `TG` are kept per net and as totals (`PWR0043`) and are not added to the density: the density is the count of the settled toggles, and a glitch that the library power tables count as an input transition is a different quantity. An entry is not used when `TC` is missing, when `TC` has no `T0` or `T1`, when `T0 + T1 + TX + TZ` is not the duration (relative difference above 1e-6), when no time is at a known value, or when a value is negative or not finite.

**Clock nets.** A net that is annotated keeps the measured values, also when it is a net of a clock: a measurement of the simulation takes the place of the rule of the clock, as a value of `activity` does. This is our rule; the reference tool is not read for it.

**Annotation by name.** The annotation is stored in the design (extension `saif`) with the name of each net, so a netlist edit does not change it; `power.report` counts the names that are no nets any more (`PWR0049`). A value of `activity` replaces an annotated value (`PWR0050` counts them).

**Evidence.** The tests of `sc-app` (`power/saif_tests.rs`) use a netlist with an inverter chain, a flop, two buses, an escaped name and a name with a divider, and SAIF files written by hand: each class and rule, the sums of the counts (19 entries and 13 nets), the density and probability by hand (`TC 100` over 1000 ns is 0.1, `T1 500` of `T0 400 + T1 500` is 5/9), the equality of the power with the same activity given through `activity` (bit for bit), the proportion of the switching power of an inverter to `TC`, and the same output at 1 and 8 threads.

**Cost.** One serial pass over the tree of the file (the walk of the reader keeps the order), which keeps the name of each entry under the scope; the classification of the entries runs in parallel; the owner of each net is found in a serial pass over integers in file order, because the order is the rule. The tables of the netlist cost one hash insert per net. Memory: the relative name and the attributes of each entry under the scope, and tables by net of the top module. The counts of the pins are made in parallel by chunk. Cells outside the match (cell internals) cost nothing beyond the walk.

**What would change it.** A simulation that names cell pins instead of nets would need a pin rule (the net of the pin). A file from a flow that flattens names with another rule would need another divider rule. A measured difference between the density rule and the reference tool on the same file would be recorded here.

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
| SAIF density and probability | $D = \mathrm{TC}/(\mathrm{DURATION} \cdot \mathrm{TIMESCALE})$, $P = \mathrm{T1}/(\mathrm{T0}+\mathrm{T1})$; `TX`, `TZ`, `IG` and `TG` reported per net and as totals | reads `T1` and `TC` only and takes the duty as $\mathrm{T1}/\mathrm{DURATION}$ |
| Activity solution | fixed point of the components, `power.max_passes` sweeps | breadth-first passes, at most 50 |

## Correlation against the reference tool

`cargo xtask bench timing-correlate --design ibex.minimal --power` (inside `nix develop .#ref`) runs both tools on the routed reference run of `ibex.minimal`: 39098 instances of the sky130 high-density library, the committed netlist, constraints and DEF, one clock of 13 ns. Our side stores the extracted networks (`route.extract`) and runs `power.report` with `timing.wire = none`. The reference tool reads the same netlist and constraints and our SPEF; with the SPEF of the reference extraction the default run changes by at most 0.13 percent. The groups are the reference tool's: sequential, combinational, clock, macro and pad. The registers are its sequential group. The design has no macro or pad. The test enable of the clock gate is named in one place, the constraints (`set_case_analysis 0`), which the timer reads as a constant; the reference tool ignores the test pin in its clock gate rule, so the two agree.

Three runs use the same netlist, constraints and networks and differ in the activity. With `--simulate` a fourth part compares the activity itself (see Random-input simulation below).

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

The cells agree: the switching power of the clock and register groups agrees to the six printed digits, so the loads and the voltage are the same, and the leakage agrees to 0.012 %. Two differences remain.

- Combinational switching, -0.66 %. The 143 tie cells (`conb`) of the design are constants for us and carry no switching power. The reference tool gives their nets the uniform value. The run prints 143 tie cell instances with a switching of 22781.3 nW in the reference tool and 0 here, and the remainder of the group after that is -9.38e-6 relative to the reference.
- Internal power, 0.05 to 0.06 % low in each group. The loads and the activities are the same, so the cause is not isolated. The candidates are the weights of the related pins ($P(\mathrm{BD})$ with `when`, in the table above), the output groups without `related_pin`, the slews and the table interpolation.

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

With the register outputs equal, the registers and the leakage agree as in the uniform run. The combinational cells are higher here: 13471 propagated nets, density sum 729.744 toggles per ns here and 713.558 in the reference tool (+2.27 %).

The reference tool limits the density of a net to one over the average of the minimum rise and fall slew at its driver (`Power.cc`, lines 740-744). The run prints those slews (the smallest average is 0.0226 ns) and counts the nets at the cap: 2 of the 13471. It then splits the propagated nets into four sets, in this order:

| Set | Nets | Density sum here | Density sum, reference | Higher here, lower here |
|---|---|---|---|---|
| Constants of `sc` (density 0) | 144 | 0.000 | 1.100 | 0, 144 |
| At the cap | 2 | 7.911 | 4.724 | 2, 0 |
| Behind a net at the cap, through cells | 543 | 122.864 | 108.719 | 447, 0 |
| The rest | 12926 | 598.969 | 599.015 | 824, 109 |

The run names 134 nets that the reference tool calls differently from the netlist reader (a port that an assign ties to a net). It matches them by their driver pin, and no net is left unmatched on either side. The two nets at the cap and the cells behind them are higher here (density sums 7.911 against 4.724 and 122.864 against 108.719); the constants are lower here, 0.000 against 1.100, and the rest agrees (598.969 here, 599.015 in the reference tool). The reference tool gives the output of a tie cell the input default (lines 952-966), which is the reason of the 144 constants being lower here. Of the 109 lower nets in the rest, the largest are `o21ai` cells of the fetch stage (the run prints three): 0.0084 toggles per ns in the reference tool and 0.0001 here; the 109 add up to 0.967 here and 1.055 in the reference tool, and the cause is not isolated. The run does not split the power by set; the power differences of the combinational group (+1.66 % internal, +2.69 % switching) are those of the nets of the table. The register outputs on no net are none in both tools, so the premise of the run holds.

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

Densities are in toggles per ns; one toggle per cycle of the 13 ns clock is 1/13 per ns. The rule finds 961 of the 992 flops that the design names `rf_reg_q_reg` (a cross-check the run prints; names do not classify). The classes are an approximation of the register file, not an exact split.

The reference tool gives the register file class a mean density of 0.06076 toggles per ns, and ours is 0.00021. The two rules explain it. The run evaluates both on one register file flop and one plain flop, from the activities each tool reported, and prints the inputs.

| Flop | Tool | Inputs | Rule | Rule value | Reported |
|---|---|---|---|---|---|
| Register file, `g_rf_flops[10].rf_reg_q_reg[0]` | Here | leaves: write data, density 0.00166, probability 0.959; word select, density 0.00036, probability 0.004; clock 0.1535 | $2ab/(a+b)$ with $a = 0.00017$, $b = 0.00402$, at the capture rate, bounded by $d_\mathrm{in} + P_\mathrm{self} f$ = 0.000035 | 0.000025 | 0.000025 |
| | Reference | data net density 0.07326, duty 0.094; clock 0.15385 | data density passed through | 0.07326 | 0.07165 |
| Plain, `core_busy_q_reg[0]` | Here | leaf density 0.01018, probability 0.968; clock 0.15385 | $2ab/(a+b)$ with $a = 0.968$, $b = 0.032$, bound 0.0102 | 0.004743 | 0.004739 |
| | Reference | data density 0.01739, duty 0.978; clock 0.15385 | data density passed through | 0.01739 | 0.01739 |

Each tool follows its own rule to within 2.2 % (the ratios of reported to rule are 0.9943, 0.9780, 0.9992 and 1.0000); the run fails beyond 5 %. The check of the reference rule uses only flops whose next-state function reads one pin, so it evaluates the pass-through branch (both flops are below half the clock density) and not the saturated one. The reference rule passes the data density through, and the data of a register file flop is a hold loop: its next-state function reads the flop's own output, so the density of the loop is an input of its own data, and the passes of the reference tool raise it toward the cap of its rule. Its register file flop above reports 0.071648 toggles per ns, near the 1/13 per ns of one toggle per cycle. Ours gives the flop the probability that it is written ($P(\mathrm{we})$ times $2p(1-p)$ per capture).

A bound by derivation, valid for any input sequence under the model both tools share (at most one change per capture): the register file has one write port, so at most 32 of its 992 flops change per cycle, a share of 32/992 of the class. The reference tool's mean for the register file class is 0.78985 toggles per cycle in the simulation table below, and ours is 0.00269. The reference tool is far above the bound, so no input sequence gives its register activity. The bound says which side is possible and not which side is right for a workload; the simulation below measures how far each tool is from inputs with the assumed statistics.

### Limits

The gate is the two runs. A limit is the largest absolute relative difference `(sc - reference) / reference` of one part of one group, at most 1.25 times the measured value or the floor of its part when that is larger (1e-4 for leakage, 1e-5 for the switching power of the clock and register groups, the bound of the single-precision sums of the reference tool over thousands of instances), so a result too low fails as a result too high does (`bench/reference/timing.toml`). The rules of the register outputs are gated by the 5 % above. The default run is printed and not gated: the register rule is a decision, and the run shows its size.

The limits protect against a change that moves the result; they do not show that the result is right for a real workload. The comparison with a simulation under the assumptions of the propagation is below; a comparison with the activity of a workload needs vector input.

## Random-input simulation

**Question.** The propagation assumes independent inputs, each with a given change rate and duty. How far is its activity from the activity of the same netlist simulated with inputs drawn by exactly these assumptions? The difference is the error of the method: reconvergence, the loops of the registers and the register rule. It is not the error of a workload. `cargo xtask bench timing-correlate --design ibex.minimal --power --simulate` (inside `nix develop .#ref`) answers it on the routed reference netlist for `sc` and for the reference tool, and prints everything below.

### Setup

- **Simulator.** Icarus Verilog [@icarus-verilog] with the functional Verilog models of all cells [@sky130-hd-models], zero delay except for one time unit at the output of each sequential primitive (`-DUNIT_DELAY=#1`; `SC_IVERILOG`, `SC_SKY130_MODELS`). The unit delay makes the output of a flop change after its clock edge, so what a flop captures does not depend on the order in which the simulator runs the events of the clock paths; a test with a shift register whose capture flop has a late clock fails without it. The models describe no state at time 0, so the copies of their primitives that the run compiles start in state 0 and no register is unknown. The run fails when a net is unknown after the warm-up, when a net is not 0 or 1 at a sample or at the end of a batch, when `iverilog` or `vvp` prints anything, and when one of them runs longer than 30 minutes.
- **Stimulus.** 418 of the 420 input bits other than the clock are two-state Markov chains (the other two are held, below). Each flips with the probability 0.1 at each active edge, so its duty is 0.5 and it changes 0.1 times per cycle, the input default of the propagation. The chains are independent and come from a fixed `splitmix64` stream (seed 20261119). The tool writes the rows of the stimulus to a file that the testbench reads; a unit test checks the change rate, the duty and the independence of neighbouring bits.
- **Held inputs.** `test_en_i` is 0, and `rst_ni` is low in the first 4 cycles and high after. Both are the same on all three sides: rows of the stimulus in the simulation, `activity` with density 0 in `sc` (probability 1 for the reset, 0 for the test enable), and `set_power_activity -input_ports` in the reference tool. The test enable is also the case analysis of the constraints.
- **Counting.** The testbench is generated from the netlist. Once per cycle, just before the active edge, it compares each net with its value at the previous sample and counts the change and the cycles at 1. A net that glitches within a cycle and comes back counts nothing. This is the measure of a cycle-based replay, and no waveform file is written. The 222 nets of the clock network are found from the structure (buffers, inverters and clock gates between the clock pins and the clock port). They are low at the sample, so they are counted by their rising edges: one pulse per cycle is the density 2 and the probability 0.5. The structural set and the nets that `sc` gives the source `clock` are the same.
- **Length.** The warm-up is 20000 cycles, then 80000 cycles are counted in 10 batches of 8000. The simulation took 374 to 404 s and the compile 11.5 to 14.9 s in the two last runs (one process; the times are the only lines that differ between runs). The run prints the class means of the first and of the last batch for the register classes, to show that the warm-up leaves no trend: the register file density is 0.00204 and 0.00203, its probability 0.3996 and 0.4162, and the other classes differ by less than 0.02. The interval of a class mean is Student's $t$ over the 10 means of the batches [@nist-t-distribution], which holds for dependent cycles and dependent nets; a binomial interval of the counts does not. The target is an interval within 5 percent of the mean for the register classes, and the run fails when one is above it. The densities reach 4.5, 1.8 and 2.0 percent (register file, other enable flops, plain flops) and the probabilities 3.4, 2.0 and 0.9. The run also prints the lag-1 correlation of the 10 batch means and the interval with the batches taken two by two (5 batches of 16000 cycles). The correlations are between -0.35 and +0.50, and the intervals with 5 batches stay within 5 percent (4.6, 1.5 and 2.7 percent for the densities, 3.4, 3.3 and 0.5 for the probabilities), so the batches of 8000 cycles are long enough for the interval.

### What is compared

The classes of the flop outputs are those of the table above, by structure. The other classes are the clock network, the primary inputs, the tie cells and the combinational nets by depth, the number of levels of cells between a net and the nearest port, flop or latch output. Densities are in toggles per cycle of the 13 ns clock, probabilities as they are.

Najm's density counts the transitions of the inputs of a gate as if no two came at the same instant. A cycle-based simulation merges the changes of one cycle into at most one change of the net. So the density of a combinational net is not the same quantity in the two, and the simulation can only be lower. A simulation with zero delay is also a lower bound on the transitions of a real circuit: the glitches of deep logic are not in it, and they are real switching power. Part of the excess of `sc` over the simulation in the deep combinational classes may therefore be real; the run does not separate the two. The static probability, the share of cycles at 1, is the same quantity in both. A flop output changes at most once per cycle in both, so the register rule is compared directly. The tool separates the effect of the formula from the error of its inputs: for each combinational net it evaluates the formula of `sc` on the simulated probabilities and densities of its inputs.

### Result

| Class | Nets | Density, simulation | `sc` | Reference | Probability, simulation | `sc` | Reference |
|---|---|---|---|---|---|---|---|
| Clock network | 222 | 2.0000 | 1.9962 | 2.0001 | 0.5000 | 0.4991 | 0.5000 |
| Register file | 1136 | 0.00190 +- 0.00009 | 0.00269 | 0.78985 | 0.398 +- 0.014 | 0.087 | 0.097 |
| Other enable flops | 815 | 0.00811 +- 0.00015 | 0.02490 | 0.43514 | 0.236 +- 0.005 | 0.230 | 0.248 |
| Plain flops | 13 | 0.03508 +- 0.00071 | 0.10787 | 0.34791 | 0.267 +- 0.002 | 0.244 | 0.244 |
| Inverted outputs | 85 | 0.01587 +- 0.00030 | 0.03221 | 0.40999 | 0.754 +- 0.006 | 0.648 | 0.638 |
| Primary inputs | 420 | 0.09952 +- 0.00007 | 0.09952 | | 0.4996 +- 0.0008 | 0.5000 | |
| Combinational, depth 1 | 594 | 0.03619 +- 0.00019 | 0.05149 | 0.38554 | 0.475 +- 0.010 | 0.492 | 0.510 |
| depth 2 to 3 | 640 | 0.04319 +- 0.00031 | 0.06660 | 0.37340 | 0.568 +- 0.001 | 0.561 | 0.547 |
| depth 4 to 7 | 2012 | 0.02095 +- 0.00026 | 0.03955 | 0.27548 | 0.637 +- 0.001 | 0.645 | 0.642 |
| depth 8 to 15 | 2147 | 0.02631 +- 0.00043 | 0.08605 | 0.61043 | 0.496 +- 0.001 | 0.512 | 0.498 |
| depth 16 and more | 8079 | 0.01977 +- 0.00023 | 0.11698 | 1.42195 | 0.465 +- 0.001 | 0.463 | 0.460 |

The intervals are the 95 percent half widths. The 143 tie cells are constants in the simulation and in `sc`; the reference tool gives their nets 0.1 changes per cycle and probability 0.5. The primary inputs show that the stimulus has the assumed statistics: 0.0995 against 0.0995 and 0.4996 against 0.5.

The run also prints, per class, the median, the 90th and the 99th percentile of the absolute error of each tool against the simulation, and the relative error over the nets with at least 100 simulated changes or cycles at 1 (a value of at least 0.00125 per cycle for 80000 cycles). The relative errors of `sc` for the density (median, 90th percentile) are:

| Class | Nets above the floor | Median | 90th percentile |
|---|---|---|---|
| Register file | 20 | 1.89 | 15.2 |
| Other enable flops | 251 | 1.23 | 2.79 |
| Plain flops | 8 | 0.17 | 2.46 |
| Combinational, depth 1 | 341 | 0.76 | 2.59 |
| depth 2 to 3 | 440 | 0.80 | 3.42 |
| depth 4 to 7 | 1748 | 0.76 | 4.88 |
| depth 8 to 15 | 1744 | 0.95 | 4.92 |
| depth 16 and more | 3725 | 3.24 | 25.8 |

Most register file flops change less than the floor in 80000 cycles, so their relative error is over 20 of 1136 nets. The errors of the reference tool are larger in every class (the register file median is 51, the plain flops 0.98).

### What explains the differences

- **Probability of combinational nets.** It agrees: the class means differ from the simulation by at most 0.018, within a few intervals (depth 1: 0.492 against 0.475 +- 0.010). Fed with the simulated probabilities of the inputs, the formula gives the simulated probability of the depth 1 nets with a mean absolute difference of 0.0029. So the independence of the inputs costs little in the probability of the first level.
- **Density of combinational nets.** The formula on the simulated inputs against the simulated net, and the propagated density against the simulated one:

  | Depth | Formula / simulated | `sc` / simulated |
  |---|---|---|
  | 1 | 1.02 | 1.42 |
  | 2 to 3 | 1.08 | 1.54 |
  | 4 to 7 | 1.19 | 1.89 |
  | 8 to 15 | 1.11 | 3.27 |
  | 16 and more | 1.36 | 5.92 |

  At the first level the formula is within 5 percent of the simulation whatever the sum of the input densities (1.05, 1.03, 1.01, 1.00 and 1.05 for the sums up to 0.02, 0.05, 0.1, 0.2 and above), so the two effects together, the merging of simultaneous changes and the dependence between inputs, are small there. One step of the formula is 2 to 36 percent too high. The propagated density is much higher than one step explains, and grows with the depth: it is the error of the inputs carried forward. At depth 1 the nets whose inputs are quiet in the simulation (a sum of 0.001 per cycle) have 0.010 in `sc`, 13 times the simulation, because the register outputs that feed them are too active in `sc` (below). The share of the excess that comes from the formula at each level and the share that comes from the inputs is not separated beyond this table.
- **Register outputs, density.** The rule of `sc` is the smaller of two terms: the closed form $2ab/(a+b)$ times the capture rate, which draws the leaves of the next-state function afresh at each capture, and a bound, the sum of the leaf densities over the cone (each weighted by the chance that it changes the next state) plus the chance of a change of state by the flop itself. The run evaluates the rule on the simulated probabilities and densities of the leaves and on the simulated clock of the flop, and prints for each class which term is the smaller one (the one that is reported):

  | Class | Flops | Bound smaller | Simulated | Closed form | Bound | Rule | `sc` |
  |---|---|---|---|---|---|---|---|
  | Register file | 1064 | 353 | 0.00203 | 0.00201 | 0.00405 | 0.00200 | 0.00287 |
  | Other enable flops | 415 | 33 | 0.01592 | 0.02724 | 0.05301 | 0.02616 | 0.04349 |
  | Plain flops | 13 | 5 | 0.03508 | 0.16086 | 0.07388 | 0.05750 | 0.10787 |

  The values are means per flop in toggles per cycle. Split by the term that is the smaller one:

  | Class | Term | Flops | Simulated | Closed form | Bound | `sc` |
  |---|---|---|---|---|---|---|
  | Register file | bound | 353 | 0.00037 | 0.00020 | 0.00017 | 0.00016 |
  | | closed form | 711 | 0.00285 | 0.00290 | 0.00598 | 0.00422 |
  | Other enable flops | bound | 33 | 0.00675 | 0.02652 | 0.01299 | 0.01965 |
  | | closed form | 382 | 0.01671 | 0.02730 | 0.05647 | 0.04555 |
  | Plain flops | bound | 5 | 0.05986 | 0.32861 | 0.05986 | 0.06044 |
  | | closed form | 8 | 0.01959 | 0.05602 | 0.08265 | 0.13751 |

  In the register file the mean of the rule is the simulated one (0.00200 against 0.00203), and both terms are active: where the closed form is the smaller it gives 0.00290 against 0.00285, and where the bound is the smaller it gives 0.00017 against 0.00037, too low. For the other enable flops the rule is 0.02616 against 0.01592 simulated, and for the plain flops 0.05750 against 0.03508. The closed form is the smaller term in 382 of 415 enable flops, where it gives 0.02730 against 0.01671 simulated, and in 8 of 13 plain flops, where it gives 0.05602 against 0.01959. The bound is the smaller term in the other 33 and 5, and in the 5 plain flops it is the simulated density (0.05986). So the excess of the rule is in the flops where the closed form is the smaller term. `sc` is higher again than the rule, from the leaves it propagated (0.04349 against 0.02616, 0.10787 against 0.05750). The leaves of these flops change slower than independent draws with the same probability would: the mean simulated leaf density is 0.01834, 0.09567 and 0.06618 per cycle, against 0.04355, 0.21052 and 0.16677 for the draws. This agrees with the excess of the closed form, and the run does not separate it from the dependence between the leaves. The run prints the rule flop by flop (`out/register_rule.tsv`).

  The run evaluates the rule for 1064 of 1136 register file flops, 415 of 815 enable flops and all 13 plain flops. The flops that are left out are all of one kind, a rule that is undefined (72, 400 and 0): $a + b = 0$, so no value of the leaves changes the state, as when the probabilities of the leaves are 0 or 1. No flop is left out for a missing cone, output or net. In the simulation 118 register file flops, 408 enable flops and 5 plain flops do not change in any counted cycle. The class means above are over the evaluated flops and the means of the result table over the whole class.
- **Register outputs, probability.** For the register file the rule on the simulated leaves gives the probability 0.088, as `sc` does (0.082 on these flops, 0.087 over the class), and the simulation gives 0.425 on these flops (0.398 over the class). The mean absolute difference is 0.42 for the rule and 0.43 for `sc`. So the error is in the rule and not in the propagated leaves: the probability of a flop that holds its value is the probability of its data at the time it is written, and the rule takes the unconditional probability of the data, as if the data and the write enable were independent. The probability of the data given the enable is not measured. For the other classes the rule is closer (0.08 and 0.01) and `sc` is farther (0.14 and 0.06). Of the flops without a reset input, 2 (both enable flops) never change in the counted cycles, and the models start them at 0, so their probability is that value and not a measurement; the flops with a reset that never change (118, 406 and 5 in the three classes) hold the reset value.
- **Clock network.** `sc` is below the simulation on the clock nets (class mean 1.99621 against 2.00000, and -0.0019 in the group power). The simulated clock pulses in every counted cycle. The run prints no enable probability of the clock gate, so the cause is not isolated.
- **Reference tool.** Its register outputs are far above the simulated density (register file 0.78985 against 0.00190, plain flops 0.34791 against 0.03508), and so are its combinational densities (depth 16 and more 1.42195 against 0.01977). The rule of the reference tool is on the page above; the simulation shows its size against a stimulus with the assumed statistics.

### Power

The run also gives `power.report` the simulated activity of every net (`activity`, with the clock network by its pulses) and compares it with the power of `sc` with the propagated activity and of the reference tool. The power with the simulated activity is the power of `sc` under the stimulus assumed by the propagation; the reference tool is not given the simulated activity.

| Group | Part | `sc`, propagated | `sc`, simulated | Reference, propagated | `sc` against simulated | Reference against simulated |
|---|---|---|---|---|---|---|
| Clock network | internal | 3.792 mW | 3.800 mW | 3.802 mW | -0.19 % | +0.06 % |
| | switching | 2.900 mW | 2.906 mW | 2.906 mW | -0.20 % | 0.00 % |
| Registers | leakage | 25.28 nW | 22.52 nW | 25.15 nW | +12.2 % | +11.7 % |
| | internal | 6.284 mW | 6.218 mW | 8.525 mW | +1.06 % | +37.1 % |
| | switching | 0.067 mW | 0.028 mW | 2.597 mW | +140 % | +9242 % |
| Combinational | leakage | 32.04 nW | 32.91 nW | 32.66 nW | -2.6 % | -0.8 % |
| | internal | 0.872 mW | 0.247 mW | 8.877 mW | +253 % | +3497 % |
| | switching | 2.678 mW | 0.700 mW | 23.092 mW | +282 % | +3197 % |
| Total | | 16.594 mW | 13.899 mW | 49.798 mW | +19.4 % | +258 % |

Both are measured against a zero-delay simulation, which is a lower bound on the switching and internal power of the combinational group, because glitches are left out; the differences of that group are not all error. The total of `sc` is 19 percent above the simulated one, because the clock network, which agrees, holds most of the power (3.8 mW internal and 2.9 mW switching of 13.9 mW). The combinational group, which depends on the density of the nets, is 3.5 (internal) and 3.8 (switching) times the simulated power in `sc`, and the switching power of the registers 2.4 times. The internal power of the registers agrees to 1 percent; the run does not split it by pin.

### Limits

Each value of the run has a band in `bench/reference/timing.toml` (`[power.simulate]`): the run fails when a value is farther from its entry than the larger of 25 percent of the entry and a floor (0.02 for the relative differences of the class means and for the per-net errors, 0.01 for the power), so a result too low fails as a result too high does. The values are the signed relative difference of the class mean of `sc` against the simulation, the median and the 90th percentile of the relative error per class, and the power differences above. The simulation is deterministic (fixed seed, one process), and the tool does not depend on the thread count. The run reports the interval of each class and fails when a register class is above 5 percent. It also fails when `sc` has no value for a net of the netlist, or the reference tool for a net that a cell drives (a net that no cell drives, a port, is not in its dump). The reference tool names some nets differently from the netlist reader: a port that an `assign` ties to a net takes the name of the net there (134 nets, for example `outputs_o[393]` is `net70`). Such a net is matched by the name of its driver pin, which both agree on. The mean of a tool for a class is over the nets it has a value for, and the simulated mean it is compared with is over the same nets.

What the simulation does not show: the activity of a workload. Its inputs are random, so the states it reaches are those of random instruction words. The comparison with a program is the replay, which needs a mapping from RTL to netlist.

## Serial parts and cost

The activity solution and the power evaluation run in parallel: the arcs, the levels, the components, the waves of a component, the instances and the sums. The results are the same at any thread count, and the tests compare them bit for bit at 1 and 8 threads. The serial parts are small beside the work:

- The Tarjan search on what is left of a component after the parallel trim and forward-backward steps, which is a part of the core of the largest component and grows with it.
- The copy of a finished component into the table of the design, once per component.
- The cut of a wave with fewer than 64 nets to evaluate, which is evaluated on the calling thread.
- The user values and the clock sources, a few entries.
- The SAIF read: the walk over the instance tree of the file, and the pass that gives each net to its first entry, both in file order. They grow with the file and cost one record or one integer per entry; the classification between them is parallel.
- The lines of `nets_out` are formatted in parallel and joined in design order; the join and the write are as large as the output.
- The copy of the lists of instances into the report: 32 bytes per instance, as large as the output.
- The setup of the power run: the pin table (12 bytes per cell pin), the library cell of each instance, and the slews of the design-rule check, which are parallel by level but store about 5 ms per level serially.

On `ibex.minimal` the activity solution takes 60 sweeps, 0.15 s at one thread and 0.08 s at 8 threads (efficiency 0.67, 8 percent of the wall time on one thread). A ring of 1.05 million nets in one component takes 2.0 s and 0.65 s, with 16 percent of the time on one thread, which is the serial setup. The power evaluation of `ibex.minimal` takes 0.03 s and 0.007 s at 8 threads once the timer is ready; 450000 instances take 0.71 s and 0.17 s. These come from the measure tests of `sc-power` on a host with a load average of 20 to 31, so they are for the order of magnitude. Peak memory is the sum of the per-net and per-pin tables above plus, per thread, the largest unit of work: a chunk of at most 512 cost units of a component, or one instance with its condition tables of at most 4096 rows.

## Revisit when

- A library with operating conditions per corner is used: the voltage comes from the scenario.
- Vector activity of a workload exists: the defaults and the register rules are checked against it. The simulation above checks the method under its own assumptions only.
- A published rule for the correlation of slow inputs from cycle to cycle exists: it replaces the bound.
