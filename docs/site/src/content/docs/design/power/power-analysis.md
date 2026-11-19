---
title: Power analysis
description: Leakage, internal and switching power per instance, from library power data and the activity of the nets, and how it compares with the reference tool.
---

## Decision

`power.report` gives the leakage, internal and switching power of each instance of a library cell for one scenario, and the sums by group. The library supplies the power data, the timer supplies the slews and loads, and a static analysis supplies the activity of every net: a transition density and a signal probability, found for independent inputs. The code is the crate `sc-power`; the command is in `sc-app`.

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

**Registers.** A register output is not propagated through the flop as if it were combinational. With $a = P(\mathrm{next}=1 \mid q=0)$ and $b = P(\mathrm{next}=0 \mid q=1)$ from the next-state function, the state is a two-state chain under independence between captures. Its probability is $a/(a+b)$ and it changes at a capture with the probability $2ab/(a+b)$. The probability that the next state differs from the present state is the quantity of Ghosh, Devadas, Keutzer and White [@ghosh-switching-activity]. The system of state probabilities $P = F(P)$ is Monteiro and Devadas [@monteiro-devadas-sequential] and Tsui, Pedram and Despain [@tsui-pedram-despain-fsm], as summarised by Najm, Goel and Hajj [@najm-goel-hajj-sequential]; for one register it has a closed form, which the code uses. A plain D flop has $2p(1-p)$, an enable flop the enable probability times that. The density is the change probability times the capture rate, which is half the toggle rate of its clock. A data input that reads the register itself (a hold multiplexer, the inverter of a toggle flop) is looked through up to four levels of cells.

**Our own rules.** Four rules have no published source and are ours.

- *The bound.* The default input activity is not independent from cycle to cycle, so the closed form alone would overestimate slow data. The density of a register is at most $d_\mathrm{in} + P_\mathrm{self}\, f_\mathrm{capture}$. Here $d_\mathrm{in}$ is the density of the next-state function over its non-state inputs, and $P_\mathrm{self}$ is the probability of an input assignment that makes the register toggle by itself. It is $d_\mathrm{in}$ for a register that cannot toggle by itself, and there is no bound for a toggle flop.
- *The latch rule.* A latch passes the density of its data while it is open and catches up with the data of the closed phase at each opening: $d = \min(d_\mathrm{in} P(G) + c\, d_G/2,\ d_\mathrm{in} + P_\mathrm{self}\, d_G/2)$, with $c$ the change probability of the closed form and $d_G$ the density of the gate.
- *The clock gate rule.* A gate that latches its enable toggles its output with its clock while the enable is 1: the clock density times the probability of the enable or of the test enable. A latch-free gate takes the Boolean difference of the AND. A test enable that takes the input default keeps the gated clock running half the time, so a note counts such gates (`PWR0014`); the correlation sets it to 0.
- *The condition rules.* A `when` condition is rewritten over input pins and the state before it is read: an output pin becomes its function, and the state `IQ` takes the probability of the register output net (`IQN` its complement). An input pin the design does not connect takes 0.5 (`PWR0026`). A condition of more than 12 variables is not evaluated (`PWR0022`).

Asynchronous clear and preset are not modelled, and a note counts the registers whose control takes the default (`PWR0024`). A net with a user activity has it, and its inputs are not followed.

What would change these: a published sequential rule that handles the cycle-to-cycle correlation of slow inputs would replace the bound; a published latch rule would replace ours; vector or simulation input would replace the defaults.

## The solution of the register feedback

The nets form a graph with an arc from each net a net reads. Reads of the same cycle (the inputs of a combinational cell, the clock of a register or a gate) are forward arcs. Reads of the data of a register and the enable of a clock gate are back arcs. The strongly connected components of the whole graph hold the feedback through registers. The condensation is acyclic, so:

- A net on no cycle is evaluated once, after every net it reads.
- A component is solved by sweeps over its nets in the order of their forward levels. A forward read sees the value of the current sweep and a back read the value of the previous one.
- A sweep is event-driven. A net signals its readers when it is more than a sixteenth of the tolerance from the value it last signalled, so small changes add up until they signal.
- A register that reads its own component takes the value of its rule until it is seen to swing between two values. Then it takes the mean of the old and the new value, which has the same fixed points as the rule [@mann-mean-value].
- The sweeps stop when no net is left to evaluate, or when the estimated distance to the fixed point is at most 0.01 for every net. The estimate for a net is its last change $c$ times $r/(1-r)$, with $r$ the larger of the last two ratios of changes. A component that is not settled after `power.max_passes` sweeps is `PWR0004`, with its size and the estimate.

`power.max_passes` is 100. A sweep costs the nets that changed, not the design, so the routed reference design needs 60 sweeps under the strict estimate. The reference tool stops after 50 passes, and a pass there is a visit of every net, so the two numbers do not measure the same thing.

## Power of an instance

- **Leakage.** The states of a cell are the assignments of the variables its conditions name. Each state has the probability of its variables and takes the value of its group, as above. The result is the sum over the states, per rail.
- **Internal power of an output pin.** A group counts once per output transition, whatever the number of its related pins. The output density is split over the pairs of a group and a related pin in proportion to $d_r\, P(\mathrm{BD}_r \wedge \mathrm{when})$: the density of the related pin times the probability that it moves the output while the condition holds [@liberty-rm, p. 301; @liberty-rm, p. 304]. The energy of a pair is the mean of the rise and fall tables at the slew of the related pin and the output load. The mean is right: an output with density $D$ has $D/2$ rises and $D/2$ falls [@liberty-ug1, p. 336]. A pin with no timed slew takes the slew of the design-rule check, and a count says how many edges had none (`PWR0021`). A group without `related_pin` on an output counts once per transition at slew 0 [@liberty-ug1, p. 336] and is counted (`PWR0019`).
- **Internal power of an input pin.** The mean of its tables at the slew of the pin, times its density and the probability of its condition [@liberty-ug1, p. 314].
- **Switching power.** $\tfrac{1}{2} C V^2 D$ for each output pin, with $C$ the late load of its net from the timer, wire included [@liberty-ug1, p. 316].
- **Groups.** A macro block, an I/O pad, the clock network (every output pin of the cell is in it, so also a cell with no output), the registers (a cell with a sequential description, which a clock gate has) and the combinational cells, in this order.

The slews of the clock network come from the timer's clock times. An ideal clock has slew 0, as in the timer, and a note counts the uses (`PWR0027`).

## Differences from the reference tool

Each difference is a decision. The reference tool is OpenSTA 3.1.0; line numbers are those of `power/Power.cc` at that release.

| Topic | Here | Reference tool |
|---|---|---|
| Register output | closed form $2ab/(a+b)$ per capture, bounded by what can change its inputs | density of the data, or $2 d (1-d)$ times the clock density when the data is faster than half the clock (a maximum, twice the expectation), lines 1036-1051; no bound, and a hold loop keeps its density |
| Latch | own rule, above | data density times the duty when the data is faster than one toggle per cycle, lines 1042-1051 |
| Clock gate | clock density times $P(\mathrm{en} \vee \mathrm{te})$ for a latching gate | $d_\mathrm{clk} p_\mathrm{en} + d_\mathrm{en} p_\mathrm{clk}$, the Boolean difference of an AND; ignores the test enable (lines 679-692, 766-788) |
| No clock | default density 0 and a note, as its documentation says | 0.1 per time unit (lines 915-917) |
| Weight of a related pin | $d_r P(\mathrm{BD} \wedge \mathrm{when})$ | $P(\mathrm{BD})$, `when` ignored for a pin the function reads (lines 1393-1418) |
| Group with several related pins | one lookup per pin at its own slew | the same; the user guide weights one slew by the toggle rates [@liberty-ug1, p. 338] |
| Output group without `related_pin` | counted once per output transition | 0 W |
| Inout pin | output rule for groups with a related pin, input rule for the others | adds input power for any pin that can be an input (lines 1150-1157) |
| Overlapping leakage conditions | the first group wins, with a warning | the sum of the groups; the duty of a group of value 0 is left out of the rest (lines 1534-1564) |
| Unconnected output pin | no power | internal power at load 0, with the density of its function |
| Ideal clock slew | 0 | the clock transition (lines 1231-1242) |
| Macro and pad | by LEF class | by Liberty attributes (line 445) |
| Voltage | `nom_voltage` | voltage of the operating conditions |
| Cells without Liberty | left out, counted | skipped |
| Activity solution | fixed point of the components, `power.max_passes` sweeps | breadth-first passes, at most 50 |

## Correlation against the reference tool

`cargo xtask bench timing-correlate --design ibex.minimal --power` (inside `nix develop .#ref`) runs both tools on the routed reference run of `ibex.minimal`: 39098 instances of the sky130 high-density library, the committed netlist, constraints and DEF, one clock of 13 ns. Our side stores the extracted networks (`route.extract`) and runs `power.report` with `timing.wire = none`. The reference tool reads the same netlist and constraints and our SPEF; with the SPEF of the reference extraction every number changes by at most 0.15 percent. Both sides take 0.1 toggles per cycle and duty 0.5 at the inputs and hold the test enable of the clock gate at 0 (`set_case_analysis`; the SDC of the reference run already has it). The groups are the reference tool's: sequential, combinational, clock, macro and pad. The registers are its sequential group.

| Group | Part | Here | Reference | Difference |
|---|---|---|---|---|
| Clock network | leakage | 3.75 nW | 3.75 nW | -0.02 % |
| | internal | 2.896 mW | 3.802 mW | -23.8 % |
| | switching | 2.900 mW | 2.906 mW | -0.2 % |
| Registers | leakage | 25.33 nW | 25.19 nW | +0.5 % |
| | internal | 6.278 mW | 8.437 mW | -25.6 % |
| | switching | 0.067 mW | 2.597 mW | -97.4 % |
| Combinational | leakage | 32.10 nW | 32.71 nW | -1.9 % |
| | internal | 0.877 mW | 8.882 mW | -90.1 % |
| | switching | 2.791 mW | 23.206 mW | -88.0 % |
| Total | leakage | 61.17 nW | 61.65 nW | -0.8 % |
| | internal | 10.052 mW | 21.121 mW | -52.4 % |
| | switching | 5.759 mW | 28.708 mW | -79.9 % |
| | all | 15.811 mW | 49.829 mW | -68.3 % |

The limits of the gate are these differences times 1.25, per part of each group (`bench/reference/timing.toml`). A difference cannot pass -100 %, so the limits of the two large ones lie above 1 and fail only on a rise.

What causes the differences:

- **Registers and combinational cells.** The engine agrees with the reference once the activities agree. A second run, kept out of the gate, gave the output of every register (2053 nets, `df*` and `edf*` cells) the same fixed activity on both sides: 0.0077 toggles per ns, which is the input default, and probability 0.5. Then the registers differ by -0.1 % in internal and 0.0 % in switching power, the combinational cells by +0.9 % in internal and +1.4 % in switching power, and the leakage of the design by 0.0 %. So the leakage, internal and switching rules, the slews and the loads agree to the precision of this check, and the whole difference of these two groups comes from the activity of the register outputs. On average over the register outputs the reference tool has 6.5 times the input default density, and ours is 6 times below it. The reasons are the listed differences in the register rule, the hold loops and the bound: the reference tool does not bound a register by what can change its inputs, so a loop through registers sustains and raises the density up to the maximum of its rule, while ours keeps the density a register can have for the inputs it is given. How much of the gap each of the three accounts for is not measured.
- **Clock network, switching.** The same within 0.2 %: both tools toggle the clock nets twice per period and load them equally.
- **Clock network, internal.** Ours is lower by 0.90 mW. That is the clock load cells: 180 buffers and inverters of the clock tree (`clkload*`) that have no output connection. In the run with fixed register activity they have 0.898 mW of internal power in the reference tool and 0 in ours. The reference tool counts the internal power of such a cell at load 0 with the density of its function. We count none, because an unconnected output pin has no net and so no activity, and an input pin adds its power to the output pin only. This is a gap in our rule, since the physical cell does dissipate. It is 0.9 mW of 49.8 mW in the total.
- **Leakage.** Within 2 %, the sum 61 nW. The remaining difference comes from the probabilities of the register outputs, which move the weights of the states, and the reference tool leaves groups of value 0 out of its rest; the share of each is not measured. With equal register activity it is 0.0 %.
- **Macros and pads.** The design has none.

The limits protect against a change that moves the result; they do not show that the result is right for a real workload. The defaults hide the largest effect, the activity of the registers, and the correlation does not tell which tool is closer to a simulation of the design. A comparison with simulated activity needs vector input.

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
- The count of unconnected-output cells matters for a design: the power of an unconnected output at load 0 is added.
- A published rule for the correlation of slow inputs from cycle to cycle exists: it replaces the bound.
