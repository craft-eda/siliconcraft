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

The activity of a net is its density $D$ in toggles per ns and its probability $P$ of being 1. All inputs of a cell function are taken as independent. The density of a combinational output is its **change density**: the probability that the function differs between two consecutive periods $T$ of the fastest clock, per ns. Each input $x_i$ is a two-state process with the probability $P_i$ of being 1 and the probability $h_i = \min(D_i T,\ 2\min(P_i, 1 - P_i)) / 2$ of a rise (and of a fall) in one period. The joint probabilities of its value in two periods are $1 - P_i - h_i$, $h_i$, $h_i$ and $P_i - h_i$. With $F$ the truth table and $J_i$ the matrix of these probabilities for input $i$:

$$
D(y) = \frac{1}{T}\Big(2P(y) - 2\,F^{\top}(J_1 \otimes \dots \otimes J_n)\,F\Big)
$$

It is evaluated exactly with one sweep of the $2 \times 2$ matrix of each input over the truth table, $n\,2^n$ steps. A function of more than 12 variables takes the default and a note (`PWR0003`). A function that reads a clock net (a clock gate, a clock mux) takes Najm's transition density instead [@najm-transition-density]: the sum over the inputs of the probability of the Boolean difference times the density of the input.

**Why the change density.** Najm's sum counts simultaneous input changes as separate output changes. On deep logic (a network of XOR cells) the density then grows with the depth and passes the clock rate: on the contest design `aes_cipher_top` it reached 62 toggles per ns on a clock of 4 per ns, and the power was 2.8 times the reference. The change density is at most $2\min(P, 1-P)/T$ by construction. The rule, with the period of the fastest clock of the mode (1 ns with no clock), is the one of the reference tool [@opensta-power-activity]. Example: an AND of two inputs with probability 0.25 and densities 1.062 and 1.071 per ns at $T$ = 0.25 ns has $(0.125 - 2 \cdot 0.11725 \cdot 0.116125) / 0.25 = 0.391$ per ns; Najm's sum gives 0.533. The tests of `sc-power` hold the hand cases (AND, OR, XOR, INV, a multiplexer, a chain of three gates). Reconvergent fan-out is not tracked: the inputs of a gate are independent, so `a AND NOT a` has the activity of an AND of two independent inputs, not 0. The period is that of the fastest clock of the mode; the reference tool takes the fastest clock that launches the inputs of the function.

**Evidence.** `aes_cipher_top` of the ISPD 2026 contest (ASAP7, 250 ps clock, the default input activity), `power.report` against `report_power` of the reference tool, both on the full RC SPEF of the global-route estimate of each netlist. The first table is the input netlist before and after the change density:

| Input netlist | Najm sum | change density | reference tool |
|---|---|---|---|
| Internal (mW) | 20.08 | 8.47 | 8.64 |
| Switching (mW) | 17.47 | 5.07 | 5.06 |
| Leakage (mW) | 0.129 | 0.129 | 0.109 |
| Sum of the net densities (per ns) | 32339 | 7539 | 7548 |

The three netlists with the rule of this page (mW):

| Netlist | Part | Here | Reference tool | Difference |
|---|---|---|---|---|
| Input | internal | 8.468 | 8.640 | -2.0 % |
| | switching | 5.066 | 5.060 | +0.1 % |
| | leakage | 0.1294 | 0.109 | +18.7 % |
| | all | 13.664 | 13.800 | -1.0 % |
| Baseline | internal | 8.171 | 8.170 | 0.0 % |
| | switching | 5.432 | 5.420 | +0.2 % |
| | leakage | 0.1475 | 0.124 | +19.0 % |
| | all | 13.751 | 13.700 | +0.4 % |
| Repaired by this tool | internal | 7.897 | 7.900 | 0.0 % |
| | switching | 5.231 | 5.220 | +0.2 % |
| | leakage | 0.1354 | 0.114 | +18.8 % |
| | all | 13.263 | 13.200 | +0.5 % |

On the input netlist the net densities have the median ratio 1.00 (p10 0.98, p90 1.02) and the probabilities agree to 0.001. The residual of the internal power there (-2.0 %) is in the registers (5.369 against 5.530 mW, -2.9 %; the combinational cells are -0.3 %). The suspected cause is the feedback registers (scan flops with a hold path), where the reference tool does not follow the state (see Registers); it is not isolated. The leakage differs by the rule of the last row of the table of differences.

**Input default.** An input port with no value of its own toggles 0.1 times per cycle of the fastest clock, with duty 0.5 (`power.input_activity`, `power.input_duty`). This is the convention of the reference tool [@opensta-commands], not of the literature. The academic convention is random inputs, which are 1 half of the time and toggle 0.5 times per cycle [@ghosh-switching-activity, Sec. 4.2]. With no clock defined the default density is 0, as the reference tool documents, and a note says so (`PWR0006`). A note counts the nets that took a default (`PWR0001`).

**Clocks.** A clock source toggles twice per period with the duty of its waveform. Buffers, inverters and clock gates after the source follow from their functions.

**Source of an activity.** Every net has a source: `default`, `clock`, `propagated`, `user`, `uniform` (the one value of the uniform mode) or `constant` (a tie cell, case analysis and the logic they reach: density 0). The share note (`PWR0001`), `activity_share` and the file of `nets_out` report them, and the uniform note counts the nets by source.

**Output pins no net carries.** An output pin that the instance leaves out, or connects to nothing, gets the activity of the rule of its function, like any output pin. The cell still dissipates at its output, so the power takes its internal power at the load 0 and no switching power. A register with no connected output keeps its state, and an unconnected complemented output takes the complement.

**Uniform activity.** With `uniform`, every net takes one density and one probability and nothing is propagated. It is the counterpart of `set_power_activity -global` of the reference tool, which skips the propagation when it is set (`Power.cc` lines 906-907) and returns the global value for every pin that is not on the clock network (lines 1606 and 1639). The clock network keeps the activity of its clock in both tools. These parts are ours:

- a net with a user value in `activity` keeps it, since a given value is more specific than a general one (the reference tool ignores pin values when the global value is set);
- a net that is a constant of the timer (case analysis, tie cells and what they drive) stays a constant, since a constant does not toggle (the reference tool gives such nets the global value);
- nothing else differs for the clock network: a net of it takes the fastest clock that reaches its driver, which is the clock the reference tool finds at the pin (`findClk`, lines 1590-1604 and 1683-1697), so a design with several clocks or a generated clock gets each tree at its own density.

A note says the mode is on and how many nets took the value (`PWR0029`); a value that is not valid is `PWR0030`. Its use is to compare the power of the cells with no activity model in between.

**Registers.** A register output is not propagated through the flop as if it were combinational. With $a = P(\mathrm{next}=1 \mid q=0)$ and $b = P(\mathrm{next}=0 \mid q=1)$ from the next-state function, the state is a two-state chain: its probability is $a/(a+b)$ [@monteiro-devadas-sequential; @tsui-pedram-despain-fsm; @najm-goel-hajj-sequential]. For one register the system of state probabilities has a closed form, which the code uses.

A flop changes at a capture when the value it takes differs from the one it holds, the quantity of Ghosh, Devadas, Keutzer and White [@ghosh-switching-activity]. Let $N(q, x)$ be the next-state function of the state $q$ and the other inputs $x$. The inputs are two-state processes as for a gate: $x_0$ at the previous capture and $x_1$ at this one, with the joint probabilities $J$ of the change density. The state $q$ of the capture before is an independent input with the probability $a/(a+b)$. The flop holds $s = N(q, x_0)$ and takes $N(s, x_1)$, so

$$
P(\mathrm{change}) = \sum_{s} \sum_{x_0, x_1} A_s(x_0)\, J(x_0, x_1)\, B_s(x_1), \quad A_s(x_0) = \sum_q P(q)\,[N(q, x_0) = s], \quad B_s(x_1) = [N(s, x_1) \neq s]
$$

It is one sweep of the $J$ matrices per value of $s$, as for the change density. The density is the change probability times the capture rate, half the toggle rate of the clock. The cases follow:

- A next state that does not read $q$ gives the change density of the data: the density of the data function, at most $2\min(P, 1-P)$ per capture. This is the cap of the reference tool, $\min(d_\mathrm{in}, \min(P, 1-P) \cdot d_\mathrm{clk})$.
- A toggle flop (`N = !q`) gives 1 per capture, whatever the inputs.
- An enable flop `N = en ? D : q` with an enable that holds from one capture to the next gives $P(\mathrm{en})$ times the change probability of $D$. An enable that changes between captures adds the term for a change from 0 to 1: the state is then the held value, which differs from $D$ with the probability $2P(D)(1-P(D))$.
- A counter bit `N = q xor c` changes when the carry $c$ is 1, whatever its history: the second bit of a 2-bit counter has 0.5 per capture.

A data input that reads the register itself (a hold multiplexer, the inverter of a toggle flop) is looked through up to four levels of cells; an input that is another register is a two-state process with the density and probability of that register.

**Our own rules.** Three rules have no published source and are ours.

- *The latch rule.* A latch passes the density of its data while it is open and catches up with the data of the closed phase at each opening: $d = \min(d_\mathrm{in} P(G) + c\, d_G/2,\ d_\mathrm{in} + P_\mathrm{self}\, d_G/2)$, with $c$ the change probability of the closed form $2ab/(a+b)$, $P_\mathrm{self}$ the probability of an input assignment that makes the latch toggle by itself, and $d_G$ the density of the gate.
- *The clock gate rule.* A gate that latches its enable toggles its output with its clock while the enable is 1: the clock density times the probability of the enable or of the test enable. A latch-free gate takes the Boolean difference of the AND. A test enable that takes the input default keeps the gated clock running half the time, so a note counts such gates (`PWR0014`).
- *The condition rules.* A `when` condition is rewritten over input pins and the state before it is read: an output pin becomes its function, and the state `IQ` takes the probability of the register output net (`IQN` its complement). An input pin the design does not connect takes 0.5 (`PWR0026`). A condition of more than 12 variables is not evaluated (`PWR0022`).

Asynchronous clear and preset are not modelled, and a note counts the registers whose control takes the default (`PWR0024`). A net with a user activity has it, and its inputs are not followed.

The stop estimate of the solution below is ours too.

What would change these: a published sequential rule that handles the cycle-to-cycle correlation of slow inputs would replace the bound; a published latch rule would replace ours; vector or simulation input would replace the defaults.

## Activity from a SAIF file or a waveform

**Decision.** `io.read_saif` and `io.read_waveform` read the activity of a gate-level simulation and store it by net name, with a fingerprint of the netlist and the kind of source. `power.report` uses it for the nets it matched (source `annotated`) and propagates the rest from them, seeded like the values of `activity`. The readers are the crates `sc-saif` and `sc-wave`, the match and the stored annotation are in `sc-power` (`annotation/`), the commands are in `sc-app`. No external crate reads SAIF; see the SAIF reader design page, and the waveform reader page for VCD and FST.

**One matcher.** Both sources go through the same code: the nets and the lookups over them, the rules below, the classes, the report, the share check, the fingerprint and the stored annotation. A source gives the matcher its instances (the instances of the SAIF tree, the scopes of the trace) with their entries (a net or port of a SAIF instance, a bit of a signal of a trace), and for each entry the time at 0, 1, X, Z, the time with no value, the toggles and, for a trace, the excursions. A trace has no ports and no divider (its names are read in the normalised form with `/`), so those rules and labels do not arise for it. The entries of a trace are in the order of the file by scope, each vector from its least significant bit; that is the walk order that decides which of two entries owns a net. A signal outside the scope and a signal that is real, string or event are classed before the match without reading them (`PWR0067`, `PWR0076`). A bit with no value in the window is its own class (`PWR0075`) and a bit at X or Z for the whole window another (`PWR0074`). Signals that share one trace identifier (`PWR0083`) and bits of vector signals (`PWR0084`) are counted as flags of the used bits. Where the explanation of a SAIF code names the file, the trace has a code of its own, so the codes of the trace are `PWR0066` to `PWR0097`. A design holds one annotation: a second read replaces the first and says which file and kind it replaced (`PWR0098`).

**Waveform values.** The window is `[begin, end]` in ticks of the file. A toggle is a change between 0 and 1, also across X or Z; the time with no value (before the first value, with the dump off) is unobserved, kept apart from X time, and leaves the probability like it. Excursions through X or Z that return to the value they left are no toggles and no glitches: they are kept per net (`PWR0082`). The duration is the window in ns from the time scale of the file; a file with none is refused (`PWR0090`), no default is taken. The density is the toggles over the whole window, so a net that is observed for part of it (a dump off, a first value after the begin) has a lower density than it had while it was observed; the unobserved time is in the output and counted (`PWR0081`), and the user sets `begin` and `end` to the part that matters. A density over the observed time only would replace this if a flow dumps with the dump off for much of the window and a measurement against the counts shows the error. A signal shares its trace identifier with a bit vector outside the scope as often as with one under it (the port of a module and the net of its parent, one signal in the trace), so the alias count looks at every bit vector of the file.

**Nets.** The nets of the match are every live net of every module the top reaches. The name of a net is the path of module instances, then the net (`blk/n9`, `u/x[3]`). A flat netlist keeps `blk/n9` as one name and a hierarchical netlist builds it from the instances; the text is the same. A module with more than one instance has no such name, so the read is refused (`PWR0058`; `uniquify` stage makes it a tree). Two nets with one name (an escaped scalar `x[1]` and bit 1 of the bus `x`) cannot both take an entry: the first in design order does, the others are a class of their own (`PWR0059`).

**Names of entries.** The key of an entry is its path below the scope, in the normalised form of the reader (segments joined with `/`) with the escapes removed. So `a\/b` (one name with a slash), `a/b` (the net `b` of the instance `a`) and `blk\\n` (the name `blk\n`) are matched to the net of that text, whatever way the file wrote them. This is the form a writer gives a flat netlist with escaped names.

**Rules.** An entry under the scope is matched by the first rule that finds a net. The label of a `NET` entry says what the spelling of the file needed: `escape`, else `divider`, else `flat`, else `name` (the first that applies, in that order).

1. A `NET` entry by its key: `escape` when the file wrote a backslash, else `divider` when it separates names with another divider, else `flat` when the entry is in an instance and the netlist keeps the name flat, else `name`.
2. `bus_bit`: `base[index]` is bit `index` of the bus `base` (`a[03]` is `a[3]`).
3. `port`: a `PORT` entry of the scope instance or of a module instance below it names a port of that module (a bus bit too); its net.
4. `driver_pin`: an entry of an instance that is a library cell of the netlist names an output pin of the cell; the net the pin drives. An input pin is its own class (`PWR0054`), an output pin that drives no net another (`PWR0055`), and any other name in a cell is a cell internal (`PWR0034`). An entry in an instance below a cell instance (the simulation model of a library cell is a wrapper that holds the primitives and the wires, as in `u1/base/Y`) is inside the cell at any depth: it is a cell internal too, never `no_net`.

Every entry ends in one class, each counted with its first names and its own code (`PWR0031` to `PWR0041`, `PWR0053` to `PWR0055`). A name that the netlist reader dropped is `no_net`: when an `assign` joins two nets the reader keeps one name (`VLG0113`) and the design holds no record of the other, though a simulator writes both, so such an entry cannot be told from a name the netlist never had. The first usable entry in the order of the walk (the nets of an instance, then its ports, then the instances below it) owns a net. A later usable entry is a duplicate: a note when it gives the same density and probability (`PWR0053`), a warning when it gives others (`PWR0036`). An entry that is not usable never owns a net and has the class of its fault, so a good entry after a bad one is used. Which entry wins is a rule of ours, stated here and in the output.

**Nets by class.** Every net is annotated, joined, a supply net, unusable, without an entry or a shared name. A supply net has a supply pin of a library cell on it and no signal pin of one: the `VDD` and `VSS` that a flow adds, which are in no netlist file. It needs no entry (`PWR0064`) and is left out of the annotated share and of the pins counted for it. A usable entry that names it annotates it, and then it is not a supply net of this class. In `power.report` such a net is a constant (density 0, probability 1 for a power pin and 0 for a ground pin, source `constant`, `PWR0065`), so it is no net that took the default activity. The switching power is taken at the signal output pins of cells and no cell drives a supply net, so it carries none: the test compares the power of a netlist with the supply connections with that of the same netlist without them, and they are equal. A net with no usable entry that a module boundary joins to an annotated net is `joined`: it takes that activity, as the timer treats the two as one net (`PWR0060`). The others take propagation. The annotated share counts annotated and joined nets over all nets of the design, so the instances below the top count. A read that annotates no net is an error (`PWR0056`) and stores nothing. A share below one half with no `min_annotated_share` is a warning (`PWR0057`), and a share below the minimum is an error (`PWR0045`).

**Values.** The fields are those of Annex I [@ieee1801-2018, Annex I]: `T0`, `T1` and `TX` are the times at 0, 1 and X, `TZ` the time at Z, `TC` the toggle count, `IG` and `TG` the inertial and transport glitch counts. The density is $D = \mathrm{TC} / (\mathrm{DURATION} \cdot \mathrm{TIMESCALE})$ in toggles per ns, and the probability is $P = \mathrm{T1} / (\mathrm{T0} + \mathrm{T1})$, the share of the time with a known value. `TX` and `TZ` time is counted per net and in total (`PWR0042`), not hidden. `IG` and `TG` are kept per net and as totals (`PWR0043`) and are not added to the density: the density is the count of the settled toggles, and a glitch that the library power tables count as an input transition is a different quantity. An entry is not used when `TC` is missing, when `TC` has no `T0` or `T1`, when `T0 + T1 + TX + TZ` is not the duration (relative difference above 1e-6), when no time is at a known value, or when a value is negative or not finite.

**Clock nets.** The reference tool bakes the clock into the activity: it does not seed a value on a leaf clock pin (`seedActivities`, `Power.cc` line 956), and for a pin of the clock network without a propagated value it returns $2 / \mathrm{period}$ with the duty of the waveform (`findActivity`, lines 1594 to 1604). A SAIF value on a clock source is not used there. Our rule is the other way: a net that is annotated keeps its measured values, also when it is a net of a clock, as a value of `activity` does. The reason is one time base. The density of every annotated net, the clock included, comes from one simulation. If the clock came from the constraints, the data nets would be at the rate of the testbench and the clock at that of the constraints. The rule is sound when the simulation ran at the clock of the constraints. When it did not, the nets with no entry, the input defaults and the slews use the constraints and the annotated nets use the testbench: a mix of two rates. So `power.report` compares the density of each annotated clock source with $2 / \mathrm{period}$ of its clock and warns when they differ by more than 10 percent (`PWR0062`).

**Annotation by name.** The annotation is stored in the design (extension `activity`) with the hierarchical name of each net and a fingerprint of the netlist: the names of the nets and, for each live pin, its instance, the master of the instance, its name and its net. The master is part of it because the power depends on it: a swap or a resize of a cell changes the fingerprint and is `PWR0061`, though no name and no connection changed. The chunks of the hash are cut over the live pins in row order, so the fingerprint is the same at any thread count, after a checkpoint and after `Db::compact`. A netlist edit does not change the annotation. `power.report` compares the fingerprint and warns when the netlist is not the one of the read (`PWR0061`), with the number of nets then and now, and counts the names that are no nets any more (`PWR0049`). An edit that keeps every name and changes what drives a net is caught by the fingerprint and not by the names. The names of the nets made since the read are not kept, so the warning gives counts and not names. A value of `activity` replaces an annotated value (`PWR0050` counts them). Annotated nets that are one flat net (a module boundary joins them) and have different values are `PWR0063`, counted and named once for each flat net however many nets it joins; the one with the higher net ID is used, and a value of `activity` wins over both.

**Evidence.** The tests of `sc-app` (`power/saif_tests.rs`, and `power/wave_tests.rs` for traces) use a netlist with an inverter chain, a flop, two buses, an escaped name and a name with a divider, a netlist with a module inside the top, and a netlist with escaped names (`a/b`, `c\d`), and SAIF files written by hand. They check: each class and rule with its code and names; the sums of the counts (19 entries and 13 nets in one file, and `adds_up` on every match); the density and probability by hand (`TC 100` over 1000 ns is 0.1, `T1 500` of `T0 400 + T1 500` is 5/9); the share over the nets of a submodule; the driver-pin and port rules; the escaped forms; a netlist edit with the counts of `PWR0049` and `PWR0061`, and an edit that moves one pin to another net, or swaps the master of an instance, with every count the same; the fingerprint at 1 and 8 threads, after a checkpoint and after `Db::compact` of a design of several chunks; entries below a cell instance (`u1/base/Y`); a name that an `assign` dropped; a supply net; three annotated nets of one flat net (counted once, the value of the highest ID); the equality of the power with the same activity given through `activity` (bit for bit); the proportion of the switching power of an inverter to `TC`; and the whole output at 1 and 8 threads. The tests of the trace use the same netlist and traces written by hand: every class with its code and message (19 signal bits and 13 nets in one trace), the window by hand (`begin` and `end`: a change at the begin is no toggle, one at the end is), time at X and Z and an excursion, a bus bit with a zero in its index, escaped names, one trace identifier for two names, a real signal, a window the trace does not cover, a SAIF file and a VCD of one simulation that give the same stored rows, the same activity of every net and the same power, an FST file and its VCD twin (one simulation of an event simulator) that give the same output, and the replacement of the annotation in both directions. Every code that only a trace raises has a test with its message (`power/wave_code_tests.rs`): pins that name an output with no net, a duplicate with the same values, nets joined across a boundary, shared names, supply nets, an alias of a signal outside the scope, a window before the first value, a dump off, a trace without a time scale, a module of two instances, a list file that cannot be written, a clock at another rate, an edited netlist, and `power.report` naming the waveform. A trace of 11000 signals (three chunks of the classification) gives the same output, list and notes at 1, 2 and 8 threads. Entries in a class that their source cannot reach fail the match (`PWR0099`), never a count without a note.

**Cost.** The tree of the file is cut into tasks of at most 2048 entries of one instance, in file order. The tasks run in parallel; one keeps no strings, only the class, the net and the values of each entry. The lookups over the nets are sorted tables, built with the stable parallel sort and searched by binary search. Serial parts: the reader (one ordered stream), the walk over the instances of the file (one step per instance, with the strings of its paths), the pass that gives each net to its first usable entry (integers in file order, because the order is the rule), the folds of the counts, the union-find of the module boundaries of a hierarchical design, and in `apply` (run by `power.report`) the copy of the row names, the flags of the rows taken, the bulk build of the map from sorted pairs and the loop that collects the nets. The pin counts, the supply nets, the lists and the fingerprint are parallel by chunk. Memory: one record of 64 bytes per entry of the file and a few words per net, plus the names of the nets.

**Measured.** The ignored tests `measure_saif_*` of `sc-power` read a SAIF file with an entry for every net, in the instance tree of the `/` of the names with escaped names, and match it, three rounds each, at 1 and 8 threads back to back. The host had a load average of 15 to 19 from other jobs, so the numbers are for the order of magnitude.

| Design | Threads | Wall | Read (serial) | Match | Apply | CPU | Efficiency | At most one thread busy | Peak RSS |
|---|---|---|---|---|---|---|---|---|---|
| `ibex.minimal`, 16310 nets, 0.7 MiB | 1 | 0.095 to 0.106 s | 0.010 to 0.013 s | 0.045 to 0.052 s | 0.037 to 0.039 s | 0.09 to 0.10 s | 1.0 | 100 % | 103 MiB |
| | 8 | 0.036 to 0.039 s | 0.011 to 0.012 s | 0.013 to 0.016 s | 0.009 to 0.011 s | 0.12 to 0.14 s | 0.42 to 0.45 | 63 to 65 % | 102 to 117 MiB |
| generated, 750001 nets, 30.6 MiB | 1 | 2.44 to 2.55 s | 0.50 to 0.54 s | 1.12 to 1.20 s | 1.15 to 1.71 s | 2.47 to 2.57 s | 1.0 | 100 % | 928 to 1001 MiB |
| | 8 | 1.12 to 1.25 s | 0.49 to 0.51 s | 0.35 to 0.41 s | 0.21 to 0.23 s | 3.05 to 3.24 s | 0.32 to 0.34 | 75 to 76 % | 913 to 972 MiB |

The efficiency is the CPU time over the wall time times the threads. The loaded design alone has 103 MiB and 847 MiB. The reader is 40 to 45 percent of the wall time of the large file at 8 threads: it reads one ordered stream and is the largest serial part of the command. The match takes a third of its time at 8 threads (the speed-up is 3.0). With timing marks (not kept in the code) on the large file at 8 threads, the nets and the sorted tables took 137 to 213 ms, the classification of the entries 49 to 77 ms, the owner pass with the folds 28 to 41 ms, the pin counts and the net classes 10 to 26 ms, and the stored annotation with its fingerprint 216 to 252 ms. The walk over the instances is 0 for this file, which has one instance. On a second file with one instance for each cell (the form a simulation with the cell models writes: 202000 instances, 400000 entries, `measure_hier_*`) the walk took 66 to 87 ms at 8 threads and 54 to 64 ms at 1 thread, and the whole match 0.46 to 0.49 s at 8 threads and 1.0 to 1.07 s at 1 thread: the walk is 14 to 18 percent of the match and the largest serial step of it. It stays serial because it is one step per instance and the other steps are larger; the seeds of the entries are a prefix sum over the instances and the paths could be built per subtree, which is the way to make it parallel when the share grows. The apply step of the same large file, at 8 threads, takes 0.21 to 0.23 s; its serial steps are the copy of the row names (4 to 7 ms), the flags of the rows (about 1 ms), the bulk build of the map (14 to 16 ms), the list of vanished names (below 1 ms) and the collection of the nets in `DesignNets::of` (9 to 25 ms): 30 to 50 ms, 15 to 22 percent of it. The sorted tables, the lookups, the activities and the fingerprint (about 100 ms) are parallel. The union-find of the module boundaries of a hierarchical design (2000 module instances, 204001 nets) took 8 to 12 ms, and one `find` for each net under 1 ms; it runs over the pins of module instances only, so it is small beside the match (0.21 to 0.23 s at 8 threads, 0.47 to 0.56 s at 1). These runs had a load average of 25 to 50 from other jobs on a 28-core host, so they give the order of magnitude. The result is the same at 1 and 8 threads, and the test compares the whole output.


**What would change it.** A flow that flattens names with another rule would need another divider rule. A measured difference between the density rule and the reference tool on the same file would be recorded here.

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

Each difference is a decision. The reference tool is OpenSTA 3.1.0; line numbers are those of `power/Power.cc` at that release, or of the file the row names.

| Topic | Here | Reference tool |
|---|---|---|
| Register output | the change probability of the next-state function with the state of the previous capture as an input; the data density when the function does not read the state; 1 per capture for a toggle flop | the density of the data function, capped by $\min(P, 1-P)$ times the clock density, lines 1024-1058; a feedback register (a hold loop through its own output) takes the density of the data function with the state as an input of no activity yet (lines 869-893) and its density is only lowered from that value. Ours follows the state; the two agree where the next state does not read the state and differ for feedback registers |
| Latch | own rule, above | data density times the duty when the data is faster than half the clock, lines 1042-1051 |
| Clock gate | clock density times $P(\mathrm{en} \vee \mathrm{te})$ for a latching gate | $d_\mathrm{clk} p_\mathrm{en} + d_\mathrm{en} p_\mathrm{clk}$, the Boolean difference of an AND; ignores the test enable (lines 679-692, 766-788) |
| No clock | default density 0 and a note, as its documentation says | 0.1 per time unit (lines 915-917) |
| Case analysis | the constants of the timer (case analysis, tie cells and the logic they reach) have density 0 | not used by the activity: the propagation has no check for constants, and a root of the graph such as a tie output takes the input default (lines 952-966) |
| Density cap | none; the change density is at most $2\min(P,1-P)/T$ | a density is at most 1 over the smallest slew at the pin (lines 740-744) |
| Period of the change density | the fastest clock of the mode | the fastest clock that launches the inputs of the function |
| Uniform activity | one value for every net; the clock network keeps its clock; a user value and a constant stay | `set_power_activity -global`: no propagation, every pin but the clock network takes the value, pin values and constants are ignored (lines 906-907, 1606, 1639) |
| Weight of a related pin | $d_r P(\mathrm{BD} \wedge \mathrm{when})$ | $P(\mathrm{BD})$, `when` ignored for a pin the function reads (lines 1393-1418) |
| Group with several related pins | one lookup per pin at its own slew | the same; the user guide weights one slew by the toggle rates [@liberty-ug1, p. 338] |
| Output group without `related_pin` | counted once per output transition | 0 W |
| Inout pin | output rule for groups with a related pin, input rule for the others | adds input power for any pin that can be an input (lines 1150-1157) |
| Overlapping leakage conditions | the first group wins, with a warning | the sum of the groups; the duty of a group of value 0 is left out of the rest (lines 1534-1564) |
| Probability of a state that names the output | the joint probability of the assignment of the cell: a condition on the output pin is rewritten over the inputs the function reads, so the states of a cell add up to 1 | the product of the probabilities of the pins in the condition, the output pin taken as independent of the inputs; the weights of an inverter with the states `A * !Y` and `!A * Y` add up to 0.5 and the unconditional value is not added. The leakage of such cells is lower there (an inverter: half) |
| Ideal clock slew | 0 | the clock transition (lines 1231-1242) |
| Macro and pad | by LEF class | by Liberty attributes (line 445) |
| Voltage | `nom_voltage` | voltage of the operating conditions |
| Cells without Liberty | left out, counted | skipped |
| SAIF: what is annotated | nets by hierarchical name, and ports and driver pins by rule | pins: a `NET` entry is looked up as a pin of the instance of the file (`SaifReader.cc` line 162). Hierarchical, internal and supply pins are skipped (lines 164 to 166). A net with no pin of that name, such as an internal net of the top, is not annotated |
| SAIF `PORT` entries | matched to the net of the port of the scope instance or of a module instance; on a cell, the driver pin rule | no action: the rule has none (`SaifParse.yy` lines 157 to 159) |
| SAIF names | a backslash and the character after it stand for that character, so `a\\b` is `a\b` | every backslash is dropped (`SaifReader.cc` line 186), so `a\\b` is `ab` |
| SAIF scope | compared as normalised names, written with the divider of the file | the instance names are joined with the divider of the network and compared as text (line 126) |
| SAIF values | non-negative integers or reals | integers only (`SaifLex.ll` lines 104 to 107). `TG` and `IK` are not tokens, so a file that has them does not parse. `TX`, `TZ`, `TB` and `IG` are parsed and not used |
| SAIF missing `TC`, `T0` or `T1` | the entry is not used (`PWR0037`, `PWR0038`) | the value is 0 (`SaifParse.yy` lines 161 to 166 start from zeros), so the density or the duty is 0, with no message |
| SAIF times against `DURATION` | `T0 + T1 + TX + TZ` must be the duration (`PWR0039`) | not checked |
| SAIF density and probability | $D = \mathrm{TC}/(\mathrm{DURATION} \cdot \mathrm{TIMESCALE})$, $P = \mathrm{T1}/(\mathrm{T0}+\mathrm{T1})$; `TX`, `TZ`, `IG` and `TG` reported per net (`TX` and `TZ`) and as totals | $D$ as ours, and the duty is $\mathrm{T1}/\mathrm{DURATION}$ (`SaifReader.cc` lines 168 and 170); `T1` and `TC` are the only values read |
| SAIF `TIMESCALE` | resolved by the reader, any value of the annex | a multiplier of 1, 10 or 100 and the unit us, ns, ps or fs; else an error (lines 93 to 106) |
| SAIF duplicate entries | the first usable entry of the walk wins; the others are counted (`PWR0036`, `PWR0053`) | the last wins: the assignment in `setUserActivity` (`Power.cc` line 196) |
| SAIF on a clock | the measured value is kept; a clock at another rate than the constraints is `PWR0062` | the clock rule wins on the clock network (`Power.cc` lines 956 and 1594 to 1604) |
| SAIF report | every class counted and named, a share, `PWR0045` to `PWR0065` | one line, "Annotated N pin activities." (line 76) |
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
- **Length.** The warm-up is 20000 cycles, then 80000 cycles are counted in 10 batches of 8000. The simulation took 340.0 and 348.3 s and the compile 14.3 and 9.3 s in the two runs of the SAIF check below (one process; the times are the only lines that differ between runs; the load of the box differed, see the cost of that check). The run prints the class means of the first and of the last batch for the register classes, to show that the warm-up leaves no trend: the register file density is 0.00204 and 0.00203, its probability 0.3996 and 0.4162, and the other classes differ by less than 0.02. The interval of a class mean is Student's $t$ over the 10 means of the batches [@nist-t-distribution], which holds for dependent cycles and dependent nets; a binomial interval of the counts does not. The target is an interval within 5 percent of the mean for the register classes, and the run fails when one is above it. The densities reach 4.5, 1.8 and 2.0 percent (register file, other enable flops, plain flops) and the probabilities 3.4, 2.0 and 0.9. The run also prints the lag-1 correlation of the 10 batch means and the interval with the batches taken two by two (5 batches of 16000 cycles). The correlations are between -0.35 and +0.50, and the intervals with 5 batches stay within 5 percent (4.6, 1.5 and 2.7 percent for the densities, 3.4, 3.3 and 0.5 for the probabilities), so the batches of 8000 cycles are long enough for the interval.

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

### SAIF check

**Question.** Does `io.read_saif` read a file that another simulator wrote, and does the activity it gives agree with the counts of the simulation above? The same command prints the answer.

**Setup.** Verilator 5.052 [@verilator] (`SC_VERILATOR`, from nixpkgs, LGPL-3.0-only or Artistic-2.0) is run as a process: its generated C++ is built and run in the work folder and is never linked into our tools. It simulates the same netlist with the same cell models (the copies of the primitives with the power-up state), `-DUNIT_DELAY=#1`, the same stimulus file and the same held inputs. The flags are `--cc --exe --trace-saif --trace-underscore --timescale 1ns/1ps -Wno-PINMISSING -DUNIT_DELAY=#1`. `-Wno-PINMISSING` is the only warning left out. The netlist has two causes of it on purpose: the load cells leave their output open, and each of the 143 `conb_1` tie cells connects only one of its two outputs. The flag also hides a missing input pin, which reads 0 in a two-state simulation. The counts path of the same command runs first and refuses such a netlist: an unconnected input reads `z` in Icarus Verilog, and the run fails on a sampled value that is not 0 or 1 (a test shows it). Any other output of the translation fails the run. The testbench is a Verilog module (the clock, the input vector and the design as `dut`) and a C++ main. The warm-up runs without tracing. The file opens at the sample before the first counted cycle, with the time at 0, and closes at the last sample, so `DURATION` is the counted cycles times the 13 ns period. The harness gives the writer the state after each rising and each falling edge. The flow then runs `io.read_saif` with the scope `TOP/sc_vtb/dut` and a `power.report` with the stored annotation. A tool that runs past 30 minutes is killed with all its child processes.

**What Verilator writes.** A backward file with one entry per bit, the root instance `TOP`, one instance per cell instance, names with a `/` unescaped and bus bits as `name\[i\]` (the [SAIF format](/formats/saif/) page). The reader accepts it with two notes and no refusal. A signal that is 1 when the file opens counts one transition, and the time between two states counts for the value of the first. So the file differs from the counts at the two ends of the window (TC one more for a net that starts at 1, T1 half a cycle off for a net whose first and last value differ), and a clock net has twice the rising edges of the counts. The run predicts each net from the counts with these rules.

**The read report.** The run prints, and gates exactly (`count/...` in `[power.saif]`), how every entry and net matched:

| Class | Entries | Reason |
|---|---|---|
| `matched:name` | 15505 | the name is the name of a net |
| `matched:escape` | 805 | bus bits written `name\[i\]` |
| `outside_scope` | 842 | the clock and the 420 input bits, in the root scope and in the testbench scope |
| `cell_internal` | 27013 | the nets inside the cell models, at any depth below a cell instance |
| `input_pin` | 41202 | an input pin of a cell; the net it reads has its own entry |
| `pin_no_net` | 80811 | a pin on no net: a supply pin, or an output left open |
| `duplicate_same` | 15889 | the output pin of a cell; its net has an entry of its own with the same activity |
| `no_net` | 134 | each is the right side of one of the 134 `assign` statements of the netlist: the netlist reader keeps one of the two joined names, the simulator writes both, and the other name is not used |

The file has 182201 entries. Of the 16312 nets of the design, 16310 are annotated. The other two, `VDD` and `VSS`, are added by the flow, are in no netlist file and have no signal in the simulator; they take the default source. A net of the netlist without an entry fails the run, and so does a net class of the list other than these two (a net of a supply pin, a joined net, a net with an entry that is not used): each is counted exactly.

**The race.** The per-net values of the file are not always the counts. Verilator evaluates the tables of the sequential primitives with blocking assignments, in an order that depends on the declaration order of the cells, and ignores the delay of the instance (`UNIT_DELAY`). A flop that captures the output of another flop on the same clock can take the new value or the old one, by the declaration order of the two. A test with a shift register of three flops declared in two orders shows it: the two simulators agree in one order and differ in the other (`a_shift_register_on_one_clock_depends_on_the_declaration_order_of_its_flops`, ignored, needs `nix develop .#ref`). Of the 16088 nets counted by their changes, 4334 have the values that the rules predict and 11754 do not. The run counts the 11754 by net class, and the counts are exact entries of `[power.saif]`:

| Class | Differ |
|---|---|
| Register file | 1006 |
| Other enable flops | 389 |
| Plain flops | 6 |
| Inverted outputs | 44 |
| Other flops | 4 |
| Combinational, depth 1 | 275 |
| depth 2 to 3 | 340 |
| depth 4 to 7 | 1764 |
| depth 8 to 15 | 1860 |
| depth 16 and more | 6066 |
| Clock network, primary inputs, tie cells, latch outputs, undriven nets | 0 |

The 222 clock nets are all exact. The run also prints the largest difference over all nets counted by their changes (5.6 relative for the density of a net with at least 100 changes, 0.63 absolute for the probability), which is the size of the race on single nets; the class means below differ by at most 1.8 percent.

**Race-free nets.** The order of the sequential cells cannot reach a net with no flop or latch in its fan-in cone, back to the primary inputs and the tie cells: its value is a function of the inputs of the same cycle. 949 of the 16088 nets are of this kind. The run fails when one of them differs from the prediction, and none does. This checks the match of the escaped bus bits and of the flat names net by net for these nets, which a class mean cannot do: a mean is the same when two nets of a class swap their entries.

**Result.** The class means of the file against the counts, relative difference of the density and of the probability, and the power by group:

| Class | Nets | Density, counts | Density, file | Probability, counts | Probability, file |
|---|---|---|---|---|---|
| Clock network | 222 | 2.00000 | 2.00000 | 0.50000 | 0.50000 |
| Register file | 1136 | 0.00190 | 0.00193 | 0.39788 | 0.39840 |
| Other enable flops | 815 | 0.00811 | 0.00819 | 0.23585 | 0.23969 |
| Plain flops | 13 | 0.03508 | 0.03524 | 0.26676 | 0.26651 |
| Inverted outputs | 85 | 0.01587 | 0.01587 | 0.75409 | 0.75493 |
| Primary inputs | 420 | 0.09952 | 0.09953 | 0.49963 | 0.49963 |
| Combinational, depth 1 | 594 | 0.03619 | 0.03632 | 0.47470 | 0.47518 |
| depth 2 to 3 | 640 | 0.04319 | 0.04316 | 0.56819 | 0.56708 |
| depth 4 to 7 | 2012 | 0.02095 | 0.02097 | 0.63665 | 0.63640 |
| depth 8 to 15 | 2147 | 0.02631 | 0.02650 | 0.49561 | 0.49539 |
| depth 16 and more | 8079 | 0.01977 | 0.01999 | 0.46515 | 0.46574 |

The relative differences of the density are at most 1.8 percent (the register file) and of the probability at most 1.6 percent (the other enable flops). The tie cells never change in the counts, and the file counts the start value of a net at 1 as one change, so their density has no relative difference; their probability is the same. The power with the activity from the file against the power with the activity from the counts:

| Group | Part | Difference |
|---|---|---|
| Clock network | switching | 0 |
| Registers | internal | +0.004 % |
| | switching | +1.31 % |
| Combinational | internal | +0.63 % |
| | switching | +0.61 % |
| Total | | +0.046 % |

The leakage differs by at most 0.12 percent (registers). The differences are those of the trajectories of the two simulators, not of the reader.

**Cost.** Two runs back to back, on a shared box (the one-minute load average at their start was 62 and 21). The translation took 13.1 and 12.8 s (0.95 GiB), the C++ build 32.6 and 29.2 s (up to 16 jobs, about 6 GiB summed over the compilers), the simulation 29.0 and 27.6 s (0.06 GiB), and the file is 15 MiB. The counts path took 340.0 and 348.3 s in the same runs. The output of the two runs is the same apart from the lines with times and the load.

### VCD and FST check

**Question.** Do the VCD and the FST of the same Verilator simulation give, through `io.read_waveform`, the activity of its SAIF file, and the same activity as each other? The same command prints the answer.

**Setup.** The sources, models, stimulus, held inputs and dump times of the SAIF run, run twice more with `--trace` (a VCD) and `--trace-fst` (an FST; `zlib` and `lz4` are in the `ref` shell), each in a folder of its own, because Verilator allows one trace kind for each translation. The flow reads both from tick 0 to the end of the counted cycles (in ps), with the scope `TOP/sc_vtb/dut`, and runs `power.report` after each. The trace of the whole run is not held: the reader scans it in parallel for the bits under the scope.

**Result.** Every net of the design (16312 nets, as `power.report` took it) is compared bit for bit:

- The VCD run and the FST run are equal on every net: density, probability and source. The entry classes and net classes of their lists are equal. Both label 14861 matched bits `escape`, against 805 in the SAIF file: a trace spells a name that holds a `/` or a `[` as an escaped identifier, which changes the label and not the net.
- The VCD run and the SAIF run are equal on 8641 annotated nets, with the time at 1, the time at X or Z and `TC` the same in the lists of all 16310. On 7669 annotated nets the SAIF density is higher than the VCD density by exactly one toggle over the window, with the same probability. These are the nets that are 1 at the first dump: the SAIF writer counts that value as a change from 0, a VCD has no change there. The two nets with no entry take propagation and are equal.

The power of the VCD run is therefore not the power of the SAIF run. This is a named class of nets, not a tolerance: the total differs by 1.7e-5 relative, and the largest part is the switching of the registers, 6.4e-4. That the class is the only cause is shown by a corrected run, a second run of the flow that reads the VCD and gives the 7669 nets the density and probability of the SAIF run through `activity`: then all 16312 nets and all the power values of every group (leakage, internal, switching) equal the SAIF run bit for bit. The power of the FST run equals the power of the VCD run bit for bit. All of these are gated exactly (`count/trace/...` in `[power.saif]`); the difference of the uncorrected power is kept in a band as the size of the correction.

Against the counts the VCD gives what the SAIF file gives: the race-free nets and the clock nets are exact, and the other nets differ by the same classes (the flops race in Verilator).

**Cost.** The files are 244.8 MiB (VCD), 40.4 MiB (FST) and 15.0 MiB (SAIF) for 80000 cycles of 13 ns. Verilator needs 11.0 s to translate, 21.7 s (VCD) or 84.8 s (FST) to build and 27.0 s or 26.2 s to simulate. The ignored tests `measure_trace_*` of `sc-power` read each file with the matcher, three rounds at 1 and 8 threads, on a host with a load average of 25 to 33 from other jobs (the numbers are for the order of magnitude):

| File | Threads | Wall | CPU | Efficiency | At most one thread busy | Peak RSS |
|---|---|---|---|---|---|---|
| VCD 244.8 MiB | 1 | 1.75 to 2.20 s | 1.77 to 2.22 s | 1.0 | 100 % | 185 to 264 MiB |
| | 8 | 0.47 to 0.55 s | 2.46 to 2.99 s | 0.65 to 0.69 | 26 to 32 % | 189 to 241 MiB |
| FST 40.4 MiB | 1 | 2.72 to 5.75 s | 2.74 to 5.91 s | 1.0 | 100 % | 187 to 194 MiB |
| | 8 | 1.63 to 1.66 s | 2.40 to 2.42 s | 0.18 | 67 to 68 % | 195 to 260 MiB |
| SAIF 15.0 MiB | 1 | 0.37 to 0.39 s | 0.37 to 0.38 s | 1.0 | 100 % | 173 to 178 MiB |
| | 8 | 0.23 s | 0.44 to 0.46 s | 0.24 to 0.25 | 85 to 86 % | 173 to 267 MiB |

The loaded design alone is 103 to 104 MiB. The VCD of 245 MiB is read in about a quarter of the time at 8 threads that it takes at 1, because its body is cut into byte ranges. The FST speeds up little: its bits are cut into chunks of at most 16384 bits, so a few chunks of work run in parallel, and the header and the table of the signals that every pass reads are the serial part ([waveform reader](/design/formats-and-io/waveform-reader/)); two thirds of its wall time have one thread busy. The SAIF file is the fastest to read because it is the smallest and holds the toggle counts already; the trace holds every change. The memory is the one of the design plus the reader and the records of the matcher.

**What would change it.** A SAIF writer that does not count the value at the start as a change would remove the class and make the power equal without a correction. A trace of a design with a very large number of signals under the scope would need the measure of the memory of the reader at that size.

### Limits

Each value of the run has a band in `bench/reference/timing.toml` (`[power.simulate]`): the run fails when a value is farther from its entry than the larger of 25 percent of the entry and a floor (0.02 for the relative differences of the class means and for the per-net errors, 0.01 for the power), so a result too low fails as a result too high does. The values are the signed relative difference of the class mean of `sc` against the simulation, the median and the 90th percentile of the relative error per class, and the power differences above. The simulation is deterministic (fixed seed, one process), and the tool does not depend on the thread count. The run reports the interval of each class and fails when a register class is above 5 percent. It also fails when `sc` has no value for a net of the netlist, or the reference tool for a net that a cell drives (a net that no cell drives, a port, is not in its dump). The reference tool names some nets differently from the netlist reader: a port that an `assign` ties to a net takes the name of the net there (134 nets, for example `outputs_o[393]` is `net70`). Such a net is matched by the name of its driver pin, which both agree on. The mean of a tool for a class is over the nets it has a value for, and the simulated mean it is compared with is over the same nets.

The SAIF check has its own table `[power.saif]` and its own band: the larger of 5 percent of the entry and 1e-4. The two runs of the check are of one netlist, one set of models, one stimulus and one pinned Verilator, and they give the same values to every printed digit, so the band holds no run-to-run noise. The floor of 1e-4 is a hundredth of a 1 percent error of a class mean or of the power, so such an error fails (a test shifts the power and a class mean by 0.01). The counts are exact: the classes of the read report, the nets off their prediction by class, and the race-free nets (none off). The tie cells never change in the counts, so the density of that class is not compared as a relative difference; every other class with no change in the counts fails the run. The clock nets are checked exactly by the run.

What the simulation does not show: the activity of a workload. Its inputs are random, so the states it reaches are those of random instruction words. The comparison with a program is the replay, which needs a mapping from RTL to netlist.

## Workload from an RTL simulation

**Decision.** The workload of `ibex.minimal` is the RTL of the variant (the files of its `filelist.f`, the RTL that the flow synthesises) running a small program in Verilator [@verilator], traced to an FST file. Verilator cannot trace only the registers, so every signal is traced, and the packed struct types are not split, so a register of a struct type is one vector like its flops.

**Testbench.** `bench/reference/ibex-sim/tb.sv` is ours: a clock of 13 ns (the period of the constraints of the routed reference run), a reset that starts high and falls at 1 ns (a flop behind the gated clock has a reset edge) and is released at 123.5 ns, one memory of 64 KiB at `0x00100000` on the instruction and the data port, and a program loaded by `$readmemh` from `+program=FILE`. The memory grants a request in the cycle it is made and answers in the next one. A store to `0x00020000` ends the run: 0 is a pass, any other value the failure code of the program. A trap ends it the same way (an `ecall` passes `a0`, any other cause fails). A load or a store outside the memory, other than the store that ends the run, fails the run. Nothing is hard coded in a path: `+program`, `+trace` and `+max_cycles` are plusargs.

**Programs.** `bench/reference/ibex-sim/programs/*.c`, each self-checking:

| Program | What it does | Words | Cycles | FST | Simulation | Memory (Verilator) |
|---|---|---|---|---|---|---|
| `loop_mem` | fills an array from a linear congruential generator, copies it as words, half words and bytes, insertion sort, checks order, sum, xor and the copies | 150 | 17724 | 1.7 MB | 0.2 s | 41 MB |
| `muldiv` | products against shift and add, the high half of the unsigned and signed products against 16-bit parts, quotient and remainder against `q * d + r == n`, division by zero | 138 | 16578 | 2.0 MB | 0.1 s | 38 MB |

They are built with `riscv32-none-elf-gcc` (`-march=rv32imc_zicsr -O2`, no library) of `pkgsCross.riscv32-embedded` in the pinned nixpkgs (GCC 16.2.0, binutils 2.46; GPL, run as a process, never linked), with `crt0.S` (a vector table, the stack, `main`, the end) and `link.ld`. Ibex starts at the boot address plus `0x80`, so the vector table fills the first `0x80` bytes. The binary becomes words of hex in Rust, no script. The Verilator build of the testbench and the RTL takes 5 s to 12 s (the box was busy in some runs) and 1.3 GB at the peak; the translation would print three `UNOPTFLAT` warnings, of the circular combinational paths of `ibex_id_stage`, `ibex_controller` and `ibex_wb_stage`, and `-Wno-UNOPTFLAT` is the only warning that is turned off. Any other warning of the translation or the build fails the step, so a port of the design that the testbench does not connect cannot pass unnoticed.

**Run.** `cargo xtask bench timing-correlate --design ibex.minimal --rtl-trace` in `nix develop .#ref` builds each program, runs Verilator once per program and writes `out/timing/ibex.minimal/rtl-trace/<program>/trace.fst`. It then runs the exact check, builds the simulators a second time with `--trace` for the VCD files that the reference tool reads (`trace.vcd` and `trace_gate.vcd`, 63 MB and 107 MB for `loop_mem`), and measures the propagation error against the replay (see "Propagation error against the replay"), which writes `propagation-error.txt`, `opensta.txt` and the per-net values `<program>/prop_<variant>.tsv`. It fails on a tool that fails, on a warning or an error of the translation or the build, on a program that does not print `TEST PASSED` and end with exit code 0, on any line of the run other than the pass line and the report lines of Verilator, and on a missing FST. `summary.txt` records the versions of Verilator and of the compiler. Verilator is handed only the headers that the sources `` `include ``, not the directories of the file list: it searches every include directory for modules and would read the primitives of the library that the flow never reads.

**Mapping.** The step reads the trace of each program with `sc-wave` and pairs it with the routed reference netlist, and writes every class with its count and first names to `<program>/mapping.txt`. The flops and the ports are read from the netlist with the compiled library (the flops are the cells that the library describes as flops, clock gates left out), not from cell names; every other sequential cell (a latch, a clock gate) is a class of its own. Flops are paired by the register name rule (`sc_core::reg_name`) and by the packed-array layout. The trace names are `ibex_tb.dut.<instance path>.<register>[bit]`; a flop is `<instance path>/<register>_reg[bit]`, with `/` read as `.` and the scopes of generate blocks kept in the path. Toggles are counted from the release of the reset (123.5 ns), found in the trace from `ibex_tb.rst_ni`, so the values that the reset sets are no toggles of the program.

The packed-array layout (IEEE 1800, packed dimensions) puts element `e`, bit `b` of an array of elements of `W` bits at bit `e * W + b` of the vector. The trace holds `fifo_i.rdata_q` of `ibex_fetch_fifo` (`logic [DEPTH-1:0] [31:0] rdata_q`, descending ranges) as one vector of 96 bits, and the netlist has `rdata_q_reg[e][b]`. `W` and the number of elements `E` are the largest indices of the flops plus one. The rule applies when `E * W` is the width of the vector, the vector is one variable with the range `[width-1:0]`, and every bit of it has one name. Otherwise the flops of the register are a class of their own, with the first names. The rule assumes that the outer range descends, as in the source; neither the netlist nor the trace says it, and an ascending outer range would reverse the elements.

On the 1968 flops of the routed netlist and the 32329 bits below the design in the trace, the two programs give the same counts:

| Class | Flops | Trace bits |
|---|---|---|
| paired by name, one to one (66 are `id_stage_i/imd_val_q_reg[e][b]`: the trace holds that array as a scope `imd_val_q` with one variable `imd_val_q[e]` per element, read as `imd_val_q[e][b]`) | 1872 (95.1 %) | 1872 |
| paired by the packed-array layout (`fifo_i/rdata_q_reg[e][b]` against `rdata_q[e * 32 + b]`) | 96 (4.9 %) | 96 |
| array register in the trace as one vector that does not fit the layout | 0 | |
| register not in the trace | 0 | |
| ambiguous name, name that is no register name | 0 | 0 |
| other sequential cells: one clock gate (`core_clock_gate_i/en_latch_reg`), no latch | 1 | |
| no flop, constant after the reset in this run (a bit that synthesis removed or the program does not use, such as `mcountinhibit_q[1]`) | | 43 |
| no flop, toggles after the reset in this run (such as `core_busy_q[1]`, `instr_rdata_alu_id_o[7]`) | | 19 |
| named `*_q`, no flop of that register (the scramble and the instruction cache logic that the configuration drops) | | 698 |
| no register name (wires, ports, outputs of modules) | | 29601 |

All 815 bits of the ports of `ibex_minimal_synth` are bits of the same name in the design scope of the trace. Every flop has the name form `<register>_reg[bit]`; none lost its name in placement, clock tree synthesis or routing of the reference flow. The rules pair all 1968 flops, and every bit that they do not pair is in a named class. Verilator writes an unpacked array as a scope with one variable per element, so `imd_val_q[1][33]` is the trace name `imd_val_q.imd_val_q[1]` bit 33; the reader renames such bits to the form of the flop name and counts them (`RPL0023`). The trace and the names say nothing about the cause of a class: a bit with no flop is constant or toggles in this run, and whether synthesis removed it, merged it or the design has no flop for it is not read from the trace.

**What would change it.** A trace that keeps the packed array dimensions, or a netlist that records the register of each flop, removes the need for the layout rule. A register with an ascending outer range needs the range from the source. A larger core with a testbench of its own gives a second workload. A program that exercises the instructions that these two do not (atomics, the cache, interrupts) changes the toggle counts, not the mapping.

## Replay of an RTL trace

**Decision.** `power.replay` takes the values of the ports and registers from the RTL trace (FST or VCD) and evaluates the combinational logic of the netlist for every cycle with zero delay. The toggles and the time at 1 of every net whose value the trace determines are exact for zero delay, so no independence of inputs is assumed for them. The result is the activity annotation of the design with the kind `replay` and the source `simulated` (one annotation per design: a later `io.read_saif`, `io.read_waveform` or `power.replay` replaces it and says so, `PWR0098`). `power.report` takes the nets the replay cannot determine through the propagation above, from the simulated nets. The code is the crate `sc-replay` on the simulation kernel `sc-sim` (page `frontend-and-synthesis/simulation-kernel`); the command is in `sc-app`.

**Mapping.** The pairing of Section "Workload from an RTL simulation" is library code of `sc-replay` (`map_names`), called by the command and by the bench, so there is one copy. Ports are paired by name and bit with the signals directly in the scope, flops by the register name rule (`sc_core::reg_name`) and, for an array register that the trace holds as one vector, by the packed-array layout. The layout assumes a descending outer range of the RTL array. The netlist does not keep the range and the replay holds no elaborated RTL, so the assumption is a note (`RPL0001`) that names the number of flops paired by it. Two more assumptions are stated here: a flop holds the polarity of its register (a flop that synthesis inverted is replayed with the wrong value, and only the exact check below sees it), and flops that share one register bit (a register that synthesis duplicated) all take its value (`RPL0025`). Every flop, other sequential cell, trace bit, port bit and net is in one class with a count, its first names and a code of its own (`RPL0025` to `RPL0049`). The toggles of a trace bit are read only for the unpaired bits of a register that has flops, to class them as constant or toggling in the window (one activity pass over the variables of those bits); the pairing needs no other pass over the trace.

**Clock.** `clock` must be an input port of the top module (`RPL0014`), so a signal that is not the clock is never sampled as data. The nets the clock port reaches through combinational cells and clock gates are the clock network and are never simulated as values: a sample per cycle says nothing about a clock. A net that reaches the clock pin of a flop, a latch or a clock gate (searched back through combinational cells and the clock pin of a gate) and is not on that network belongs to another clock or gates a clock in logic. It is the class `other_clock` (`RPL0015`) and is not simulated either. A matched flop whose clock pin the sampling clock does not reach is counted with its name (`RPL0016`): its value per cycle is the register's only if both clocks are the same.

The nets that carry a pulse have a **tick row**, 1 in each cycle in which the net pulses (the cycle's rising edge reached it): the clock port (every cycle but the first), the output of a buffer (its input's row), and the output of a latch-based clock gate for rising-edge registers whose enable pin and test pin are simulated (`tick(clock) & prev(enable)`: the gate latches its enable at the edge, so the clock passes in the cycle when its enable was 1 at the sample before). Gates in a chain AND through. An inverter, a mux, a divider and a gate with an enable that is not simulated end the search: the nets behind them are a class of parts (`RPL0052`). The registers, the clock gates and the buffers and inverters of the clock tree are counted from these rows (below).

The period of the clock nets is the trace's. The annotation holds the clock port net with the density `2 / period` (the period is the mean time from the first to the last edge over the cycles between them) and the probability one half, so the clock network and the data densities share one time base, and the clock nets that propagation follows from the port carry it. A trace at another period than the constraints is a warning that names both periods (`PWR0103`, tolerance 10 percent, in `power.report`, where both are known); the slews and the nets with no entry keep the constraints. A test replays a trace of a 10 ns clock against constraints of 1 ns and requires the warning with both periods and the clock net at the density of the trace.

**Evaluation.** The trace is sampled at the rising edges of the clock: the sample of a cycle holds the value each bit had just before the edge, which is the value a flop captures, the state that held in that cycle for a register output, and the value the logic settled to for a port. A cycle then depends on no other cycle. A net holds `64 x W` cycles in `W` words, and the graph is evaluated once per block with zero delay, level by level, in parallel by cost (the kernel), with the cell functions of the compiled library: one table node for a function of up to 6 inputs (the placed build takes tables, equal tables share one program), operations for a larger function (an and-inverter graph; a test replaces the AND of the library by an and-inverter graph and gets the same counts). The matched flop outputs are inputs, as functions of the state (`IQ`, `IQN`); `IQN` is taken as the complement of `IQ`, which is not the value of a cell whose `clear_preset_var` makes the two equal while clear and preset are both active. The toggles of a net are the popcount of the row against the row shifted by one cycle, with the last cycle of the block before as the carry; the first cycle is no toggle, and a hazard inside a cycle counts none. The density is the toggles over the duration, which is the cycles times the mean period of the clock (the time from the first to the last edge over the cycles between them; a window of fewer than two cycles is `RPL0018`), and the probability is the cycles at 1 over the cycles. A sample at X, Z or with no value takes the value of the cycle before, as a signal that did not change, and 0 in the first cycle, which has none; the bits, the samples and the first names are counted (`RPL0010`). A replay that pairs no input is `RPL0017`.

**Which nets are simulated.** A net is simulated when its value is known in every cycle: an input port the trace holds, the output of a matched flop, the output of a combinational cell whose inputs are all simulated, a constant. Every other net is in one class: `clock`, `other_clock`, `unmatched_port`, `unmatched_register`, `other_sequential`, `open_input`, `propagated`, `loop` (in a loop of combinational cells, or after one), `no_function`, `three_state`, `undriven` and `multi_driver`. Their activity stays that of the constraints (the clock networks) or comes from the probabilistic propagation from the simulated values. The report gives the counts and the shares of simulated, clock and other nets. `min_simulated_share` fails a replay below it (`RPL0019`); without it a share below one half is a warning (`RPL0020`).

**Power.** `power.report` reads the stored density and probability of a simulated net like any annotated net (source `simulated`), so the switching power is `0.5 C V^2 D` from the exact toggles. A test computes it from the library (the rising input capacitance of the next inverter, 1.8 V, the toggles of the trace) and the report equals it to 1e-6. The leakage and the internal power of a cell come from counts where the replay has them ("Counts of the cells"); the rest of the cell takes the state probabilities from the net values under independence between the pins of one cell (the rules in "Power of an instance"). The power of the replay is compared with the propagated power and with the reference tool in "Propagation error against the replay".

**Counts of the cells.** For every cell with power data the replay counts what the Liberty groups of the cell say, from the values of its pins in the cycle and in the cycle before (`sc_power::counted`). A **part** is the leakage states of a cell, or the internal power groups of one pin. The parts of a library cell are merged into one **program** (and, xor and multiplexer operations over the values of the pins; a `prev` reads a variable only, `prev(f(x))` being `f(prev(x))`, so what the parts share of the cycle before is made once). The counts are no nodes of the graph. After the graph is evaluated for a block, the programs of the counted instances run over the rows of the block (the instances cut into tasks by the cost of their programs, each task with a scratch of `ops x W` words of its own), count the ones of each output and add them to the counters of the instance. The carry of a `prev` is the last cycle of the block before, which the rows keep (`Values::finish_block` runs after the counters have read the block). The counters are integers and each instance is in one task, so the counts are equal at any thread count and for any `W`.

A part is counted when every value it reads is known: a simulated net, the state `IQ` of a matched flop, the state of a clock gate (its enable in the cycle), or a clock pin or a pin of a clock cell on a net that carries a pulse. Any other part is in a class with a code and takes the probability model: `state` (a flop with no register in the trace, `RPL0050`), `latch` (the state of a latch, or of a clock gate whose enable is not followed, `RPL0057`), `pin` (`RPL0051`), `clock` (a pin on a net with no pulse, or a sequential cell with no plain rising clock, `RPL0052`), `no_clock` (a clock pin on no net, `RPL0058`), `too_large` (`RPL0053`) and `inout` (`RPL0054`). The class of a part is the lowest of the values it cannot read, so it does not depend on the order in which the part names them, and each instance is named once in the first names. The rules, with the cycle `t` the sample just before edge `t`:

- *Leakage.* In each cycle, per supply pin, the state is the first conditional `leakage_power` group in file order that holds, and the values of the supply pins add. A supply pin with no holding group in a cycle is uncovered in it and takes its share of the value of a state no group covers: the cell value split equally over the supply pins that have conditional groups, in the counts and in the model. The leakage is the sum over the groups of the value times the share of the cycles. With exact probabilities this is the model of "Power of an instance".
- *Output pin.* An output change is the output in cycle `t` against cycle `t - 1`. Its energy is the table of the edge (`rise_power` for a rise) at the slew of the related pin edge that caused it and the load of the net, as the model reads it. The related pin edge is the same edge, or the other for a negative unate pair (the rule of the model), and for a sequential cell the rising edge of the clock whichever edge the output makes, since the cause is the active edge. The count is by edge, group and related pin, and the power is the sum of the counts times these energies over the duration.
- *Which pins caused it.* For a combinational cell the **decisive** pins are the pins of the function and the related pins that changed in the cycle and whose change alone changes the output at the new values of the others; when none is (a majority gate whose two inputs changed), the pins that changed. The energy of the change is shared equally over the decisive pins, and each decisive pin that is the related pin of a group takes its share of that group; a decisive pin with no group takes its share to no group, and a change no decisive pin has a group for is counted as unmatched. A count of an event is in units of 1/27720 of an event (27720 is the least common multiple of 1 to 12, so every share of up to 12 pins is an integer and the counts are equal at any thread count). The cycles where more than one pin was decisive are counted with all output changes, and their share of all output changes is reported (`RPL0055`). For a sequential cell the cause is the clock pulse of its pin, and an output change in a cycle where an asynchronous clear or preset holds, now or in the cycle before, is counted apart and gives no energy (`RPL0059`), because the trace cannot tell it from a change of the clock. The rule is ours, as the reference gives none: the Liberty user guide describes pins that switch together only through `rising_together_group`, `falling_together_group`, `switching_together_group` and `switching_interval` [@liberty-ug1, pp. 327 to 330], which the Liberty reader drops with a note, and says that internal transitions that cause no output transition are minor and are ignored [@liberty-ug1, p. 312]. What would change it: a library whose together groups are read (the group of the pins that switch together applies when they do), or a comparison of the shares (equal, or by the arrival of the inputs) against the power of an outside tool on the gate-level trace. The share is applied in the stored units, so another rule needs a new replay.
- *Condition.* The `when` condition of a group is read at the new values of the pins; for a sequential cell at the old values, the state before the edge. A group without `when` is the default of its pin: the Liberty reference derives it from the state-dependent groups (`default_value_selection_method`, [@liberty-ug1, p. 759]) and says that `when` decides whether a table is accessed [@liberty-ug1, p. 330], not how a tool picks among several. The rule is ours, and the same in the counts and in the probability model: a default group applies when no group with a `when` of the same pin and supply pin, whose related pins share one with its own (or that has none, as it has none), holds. What would change it: the power of an outside tool on a library with both kinds of group. A change no group applies to gives no energy and is counted (`RPL0056`).
- *Groups without `related_pin` on an output* apply to every output change their condition holds for, at the input slew 0, as in the model, and take a whole event.
- *Input pins.* An edge of the pin in the cycle, with the condition at the new values, at the slew of the pin and the load 0.
- *Clock pins and clock cells.* The clock pin of a flop, of a latch-based clock gate for rising-edge registers and the pin of a buffer or inverter on a net that carries a pulse have one rising and one falling edge in every cycle in which the net pulses. A rising edge reads the condition at the old values and a falling edge at the new ones. The output of a clock gate has an edge pair in each cycle the gate passes. A buffer or inverter on a pulse net is counted by its pulse parts: an edge pair at its input and at its output in every pulsing cycle, when none of its groups has a condition. A cell clocked on the falling edge, on two clocks, or a latch has no plain rising clock, and its pin parts are in the class `clock`.
- *Not counted:* inout pins, supply pins, a part larger than the counts read (more than 12 variables in a condition, more than 12 pins to share a change over, more than 64 parts of a cell), and a clock behind an inverter, a mux or a divider.

The counts are stored with the annotation by instance name (the sections `activity.cells.*`): the cycles, and for each counted instance the key of its library cell and of the layout of its parts (a hash of the cell name and of the items of each part in order), the mask of its counted parts and their counts in part order. `power.report` reads them back, matches the instance names to the design (`PWR0106` for a name the design lost), uses an instance only when the key matches the library cell and the counts fill exactly the parts the mask names (`PWR0105`: another library, another corner with another order of groups, or a cell swapped to another master of the same name), takes none when they are too many to address (`PWR0108`), and reports per group how much of the leakage and the internal power came from counts (`PWR0107`). A checkpoint written before this layout, or with an activity annotation and no counts sections, does not load: formats stay as they are until the first release candidate.

**Exact check.** `bench timing-correlate --design ibex.minimal --rtl-trace` also simulates the routed netlist with the cell models of `io.write_cell_models` (zero delay, flops as nonblocking assignments) in Verilator under the same testbench and program, reads the gate-level FST with the matcher of `io.read_waveform`, and requires the replay to equal it. The clock rises at `t_k = t_0 + k P`, and every net of the gate-level run changes only at a rising edge, so the gate-level window is `[t_0 - P, t_{N-1} - 1]`: the value at its begin is the sample of cycle 0, the changes in it are those between consecutive samples, and the last sample is held for `P - 1` ticks. So `TC` equals the replay's toggles and `T1 = P x ones - last` over `T0 + T1 = N P - 1`, compared exactly (equal integers give equal quotients). The check first requires every rising edge of both traces to be at `t_0 + k P`, in windows of 8 cycles (the first and last edge and the count of each window), not only the mean period. The same window samples every matched flop output of the gate-level trace against the RTL register bit, cycle by cycle. The build of the gate-level testbench turns off `PINMISSING` for the file of the netlist only (a control file), after the check that no input pin of the netlist is open (323 output pins drive no net). The limit of the check: the cell models and the replay both come from the compiled library functions, so a wrong compile of a Liberty function is in both and the check does not see it. Any difference fails the step.

The counts of the cells are checked by scalar code in the bench that shares nothing with the kernel graphs or the programs of the replay (`rtl_counts.rs`):

- It makes its own list of the parts of every library cell from the Liberty groups (the leakage part, each pin with groups, each group, related pin and edge, and the counts of unmatched, all and shared changes) and requires the list of the replay to equal it for every cell of the design, so a group the replay leaves out is a failure. A test requires the two lists equal for every cell of the sky130 library, and the scalar count equal to the count of the graphs on random values of the pins for 24 real cells (flops with and without reset, scan flops, clock gates, buffers, inverters, complex gates).
- It finds the nets that carry a pulse by its own search from the clock port (buffers, and clock gates by their enable pins), and requires for each of them that the net is 0 before every rising edge and, before the falling edge that follows the rising edge of cycle `t - 1`, 1 exactly when the net pulses in cycle `t`. That is the gate-level trace against the pulse of the check, for the gated clocks too. The set of pulse nets and the number of pulsing cycles of each (the ones of the tick row of the replay) must equal the replay's.
- It decides for every part of every instance whether it is counted, in which class it is not, or whether it is of the other kind (a pulse part off a pulse net, a pin part of a buffer on one), from what the part reads, and requires the class of every part, the counts of every class and the total of the parts of all instances to equal the replay's. For every counted part it counts, cycle by cycle, from the gate-level samples of the pins (every net is known there), what each count means by the rules above, and requires every count the replay made to equal it.
- The stored form is applied back to the design and must equal the counts of the replay, and `power.report`'s `analyse` runs on the counts of the replay and on the scalar counts and must give the same power for every group and instance, bit for bit. The energy itself (the tables, the slews and the loads) is the same code on both sides, so it is not checked here; the comparison with the power of an outside tool on the gate-level trace is a separate step.

Both programs, from the release of the reset (123.5 ns):

| | `loop_mem` | `muldiv` |
|---|---|---|
| cycles in the window | 17716 | 16570 |
| nets simulated by the replay | 16088 | 16088 |
| equal in toggles and in time at 1 | 16088 | 16088 |
| toggles or time at 1 differ, no gate-level entry | 0 | 0 |
| matched flops compared in every cycle, differ | 1968, 0 | 1968, 0 |
| not simulated: clock | 222 | 222 |
| other classes | 0 | 0 |
| nets that carry a pulse (check, replay); equal to the gate-level trace | 222, 222; 222 | 222, 222; 222 |
| instances with parts; counted parts (leakage, pin, pulse) | 15613; 66785 (13244, 53141, 400) | 15613; 66785 (13244, 53141, 400) |
| counts compared, equal | 327235, 327235 | 327235, 327235 |
| parts of all instances (check, replay); of the other kind | 69154, 69154; 2418 | 69154, 69154; 2418 |
| parts not counted by class, check and replay: `pin` | 2369, 2369 | 2369, 2369 |
| other classes (`state`, `latch`, `clock`, `no_clock`, `too_large`, `inout`) | 0 | 0 |
| output changes; with the energy shared over more than one decisive pin; no group applies | 27372068; 2119643; 0 | 29992075; 2762439; 0 |
| power from the scalar counts against the replay's | equal | equal |

The 222 nets of the clock network all carry a pulse, among them the nets behind the clock gates, so no part is in the class `clock` and the registers and the clock tree are counted. The 2369 parts of the class `pin` read a pin that is not simulated, which in this design is a pin on a net of the clock network (every other net is simulated): a condition that names the value of a clock pin.

**Power of the replay against the model.** The same run gives the power of the routed netlist in nW with the constraints of the flow (`flow.sdc`), from the replayed activity, once with the probability model for the leakage and the internal power (the model of "Power of an instance" on the simulated nets) and once with the counts. The model reads the default group and the uncovered leakage states by the rules of the counts. Switching power is the same in both (the same exact toggles, the clock nets at the period of the trace). The part in brackets is what came from counts, `loop_mem`:

| Group | leakage, model | leakage, counts (from counts) | internal, model | internal, counts (from counts) | switching |
|---|---|---|---|---|---|
| clock network | 3.8 | 3.8 (0) | 4 967 735 | 4 967 456 (4 967 456) | 2 207 760 |
| registers | 25.4 | 25.4 (0) | 8 217 082 | 8 216 590 (8 216 590) | 69 542 |
| combinational | 32.7 | 32.8 (32.4) | 1 087 880 | 1 087 871 (1 087 871) | 1 405 727 |
| total | 61.9 | 62.0 | 14 272 697 | 14 271 917 | 3 683 029 |

On `muldiv` the totals are 62.0 and 62.1 nW of leakage and 14 522 604 and 14 518 385 nW of internal power, and 4 017 849 nW of switching power; the combinational internal power is 1 333 387 against 1 329 994. The internal power from counts is within 0.26 percent of the model in every group of both programs (the combinational group of `muldiv` moves most, by -0.25 percent, and the total by -0.03 percent): the two readings agree where the cells follow the independence assumption of the model, and no outside reference says which is closer, so the counts do not claim a gain in accuracy. They show where the model's assumption holds (the registers and the clock tree, whose cells switch with their clock) and give the per-arc and per-state numbers the model cannot give. The leakage parts of the registers and the clock tree read the value of a clock pin, which is not simulated (the class `pin`), so their leakage stays on the model.

The 16310 nets are 16088 simulated (98.6 %) and 222 of the clock network.

**Cost.** The bound on the memory, in bytes, is `100` per net (the tables of the plan), `96 + 8 W` per node (graph, counts, level, order and slot while the graph is built, and the values of a block), for the counts of the cells `5` per part of every instance with power data while the plan is built and, per counted instance, `20`, `4` per variable of its program and `8` per counter, `160` per trace bit under the scope (the names and the keys of the pairing), `21 + 32 W` per sampled bit, and per thread 16 MiB (the sampler) and `8 W` bytes per operation of the largest program (the scratch of a task of the counts). The graph holds the nets and the pulse nodes of the clock gates only. `W` is 16, lowered by half while the bound is above `memory_mb` (default 1024), down to 1; a bound above the limit at `W` of 1 is `RPL0009`, and an allocation that fails is `RPL0013`. The plan knows every term but the sampler's from the library and the instances, so it checks the bound at `W` of 1 when the numbers of nodes and counters are known, before the graph and the temporaries of its build are allocated: a replay that does not fit stops there, not after the allocation. A test requires the sizes the check sees to equal those of the plan that is built. The process memory that the replay added stayed below the bound in every run measured.

Everything that grows with the design is built in parallel: the tables of the plan and of the netlist by rows, the clock sets and the pulse nets by frontiers (`reach` and rounds of one hop), the levels of the arcs by waves (`levels`), the readiness of a wave and the classes, the numbers of the nodes by a scan over the sizes of the functions, the level of every node (by waves for the nets), the order of the nodes by level (a stable counting sort), their slots, the nodes of the kernel graph (`Graph::placed`: each slot asked once, in chunks of 4096, equal tables sharing a program), the counted parts and their classes, and the copy of the inputs of a block by rows. The counts are evaluated per block in parallel: instances cut by the cost of their programs, a scratch of `ops x W` words per task, so at most threads times the largest program times `W` words, each instance in one task. What is serial is the loop over the waves and over the rounds of gates (the depth of the logic and of the clock gates, two small tasks per wave) and the merge of the parts of the folds. The measure is `measure_replay_ibex` and `measure_replay_generated` in `crates/sc-replay/tests/it/measure.rs` (`SC_REPLAY_COUNTS`, `SC_REPLAY_MEMORY_MB`, `SC_REPLAY_THREADS`), release build, each row a process of its own, back to back with `origin/main` before the change (the serial `Builder` emission, no counts, rows "before") in two rounds; the one-minute load average at the start of a run was 4.7 to 9.5 (the box is shared). The peak resident memory includes the 1.6 GiB that the test holds for the generated netlist and its design:

| `loop_mem` of `ibex.minimal` (16310 nets, 17725 cycles), wall | 1 thread | 8 threads | 28 threads |
|---|---|---|---|
| whole replay, nets only, before | 0.079 to 0.109 s | 0.061 to 0.071 s | 0.076 to 0.098 s |
| whole replay, nets only | 0.079 to 0.092 s | 0.059 to 0.074 s | 0.075 to 0.084 s |
| plan, with counts (14921 nodes, 78 levels) | 0.021 to 0.024 s | 0.010 to 0.012 s | 0.016 to 0.022 s |
| whole replay, with counts | 0.398 to 0.411 s | 0.116 to 0.173 s | 0.113 to 0.126 s |
| CPU time, whole replay, with counts | 0.40 to 0.41 s | 0.60 to 0.87 s | 1.20 to 1.24 s |
| efficiency, whole replay, with counts | 1.00 to 1.01 | 0.63 to 0.65 | 0.35 to 0.39 |
| time with at most one thread busy, with counts | 100 % | 28 to 30 % | 35 to 42 % |
| peak resident memory, with counts | 134 MiB | 190 to 194 MiB | 163 to 211 MiB |

| Generated netlist (1001001 nets, 4096 cycles), wall | 1 thread | 8 threads | 28 threads |
|---|---|---|---|
| plan, nets only, before (1001001 nodes) | 0.390 to 0.400 s | 0.185 to 0.187 s | 0.275 to 0.373 s |
| plan, nets only (1001002 nodes, 1849 levels) | 0.518 to 0.519 s | 0.168 to 0.177 s | 0.175 s |
| plan, with counts | 0.614 to 0.620 s | 0.180 to 0.204 s | 0.188 to 0.216 s |
| whole replay, nets only, before | 0.784 to 0.787 s | 0.377 to 0.385 s | 0.532 to 0.642 s |
| whole replay, nets only | 0.891 to 0.904 s | 0.388 to 0.391 s | 0.448 to 0.458 s |
| whole replay, with counts | 3.62 to 3.65 s | 0.828 to 0.859 s | 0.716 to 0.794 s |
| CPU time, whole replay, with counts | 3.63 to 3.67 s | 5.46 to 5.67 s | 12.9 to 13.4 s |
| efficiency, whole replay, with counts | 1.00 to 1.01 | 0.82 to 0.83 | 0.58 to 0.67 |
| time with at most one thread busy, with counts | 100 % | 17 to 18 % | 21 to 24 % |
| bound, with counts (default `memory_mb` 1024) | 487 MiB | 599 MiB | 919 MiB |
| peak resident memory, with counts (nets only) | 1906 MiB (1728) | 2069 to 2070 MiB (1874 to 1875) | 2033 to 2059 MiB (1884 to 1888) |

The counts are no nodes of the graph: the graph of the generated netlist is 1001002 nodes with them, and the replay of a million cells with counts takes 0.5 GiB more than the process holds before it, inside the default `memory_mb`. Against the nets alone, the counts cost 4.0 times at one thread, 2.1 to 2.2 at 8 threads and 1.6 to 1.7 at 28 on the generated netlist (1.6 to 2.3 times at 8 threads on `ibex.minimal`): the programs do the work of the nets again, per block, in cache. The counts are on by default because the replay of a million cells with them fits the default memory and costs at most 3 times the replay of the nets at 8 threads (the rule for defaults of this area; `cell_counts = false` leaves them out). A design of ten million cells fails with `RPL0009` at the default before the graph is built, and the message names the bound.

The nets alone are as fast as before the counts at 8 threads (0.388 to 0.391 s against 0.377 to 0.385 s) and faster at 28 (0.45 against 0.53 to 0.64 s), and 14 percent slower at one thread (0.90 against 0.79 s). This is an exception to the rule that a parallel pass costs no more than the serial one at one thread, beside the one of the simulation kernel: the plan does the work of the parallel algorithms on one thread, 0.52 s against 0.40 s of the serial build. It is accepted because 8 threads are within 2 % and 28 are faster, and the serial build grows with the design. The trace of `loop_mem` is small (2 MB), so 8 and 28 threads give little wall time beyond 8 for the nets alone. `SLICE_STEPS` of the FST reader was set to 512, 1024, 4096 and 16384 earlier and stays at 4096.

**What would change it.** A trace that keeps the packed array dimensions, or a record of the RTL ranges in the design, removes the assumption of `RPL0001`. A trace of a netlist with several clock domains needs one sampling clock for each. A glitch-aware evaluation with the arc delays of the timer would count the hazards inside a cycle that the zero-delay replay cannot. The reference tool on the gate-level trace agrees with the model on the same activity to 0.05 percent, and the counts differ from the model by up to 0.45 percent (the leakage of the combinational group) and 0.21 percent (its internal power in `muldiv`). No outside tool reads counts, so none says which of the three rules that are ours (the shares of simultaneously changing pins, the default group and the active clock edge of a sequential arc) is closer; the counts are the exact reading of the trace under those rules, and the model and the tool are the independent-pin reading. A clock behind an inverter, a falling-edge flop, a latch and a clock mux are classes of parts and keep the model; counting them needs the active edge of the register in the reading of the old and the new values. A count per set of decisive pins (instead of the shares stored in units) would let `power.report` change the rule without a new replay, at a factor of the number of related pins in the memory of the counters.

## Propagation error against the replay

**Decision.** The replay of a trace is exact for zero delay (the exact check above), so it is the reference for the activity that `power.report` propagates. `bench timing-correlate --design ibex.minimal --rtl-trace` measures the error of the propagation against it, per net and per group of power, on the two programs. It tells the error of the formula on one cell from the error that a cone accumulates, and a reference tool reads the same traces. The propagation is not changed by this measure; the numbers say where its error is. The limits are the `[[replay]]` entry of `bench/reference/timing.toml`: counts are exact (the shares below are counts of nets), a power error is held to 0.001 of the replayed power of its group and part, and every other value to 0.1 % (the run is deterministic). A test fails a change of 1 % of the power of a group.

**Inputs.** The routed netlist and constraints of the reference run, the two programs of "Workload from an RTL simulation" and the replay of each from the release of the reset. The testbench clock has the period of the constraints (13 ns). The replay gives the clock nets the density of the trace period (`2 / period`), so data and clock share one time base; a trace at another period than the constraints raises `PWR0103` in `power.report`, which names both periods. The runs are steps of one flow with the same power model, so they differ only in the activity they start from:

- **(a) registers and ports given.** The matched input ports and every output of a matched flop (2473 nets) take their replayed density and probability. Every other net is propagated. This is the propagation through the logic between registers.
- **(b) ports given.** The matched input ports alone (420 nets) take their replayed values. The registers take the register rule. This is the vectorless estimate for a known input workload.
- **(c) default.** Every input takes the input default of the knobs. Printed for the power only.
- **(d) flop outputs propagated.** Every simulated net but the 2053 flop outputs (14035 nets) takes its replayed value, so a flop output is the register rule on exact inputs, the case of the random-input simulation.

The replay of the same trace is the reference: `power.replay`, then `power.report`. The run checks itself and fails on any of these, with or without knobs (the limits alone are skipped under a knob):

- the replay step of the flow differs from the replay of the bench on a net (density to 1e-6, probability to 1e-9);
- a given net of (a), (b) or (d) has another density (1e-6 relative) or probability (1e-9) than its replayed value;
- the one-step value (below) of a net whose cell reads given nets only differs from (a);
- the VCD files differ from the FST files.

The 222 nets of the clock network have no replayed value and are not compared. The power of the replay is the power of `power.report` on its annotation: the switching power from the exact densities, and the internal power and the leakage from the counts of the arcs, the edges and the states where the replay has them ("Counts of the cells").

**VCD files.** The reference tool reads VCD, so the simulators are built a second time with `--trace` and run on each program (`loop_mem`: 63 MB for the RTL and 107 MB for the gate-level trace). The step checks that these files hold what the FST files hold: the replay of the RTL VCD equals the replay of the RTL FST on all 16088 simulated nets (toggles, cycles at 1 and last value) and on the window, and the exact check of the gate-level VCD against the RTL VCD passes (16088 nets equal, 1968 flops equal in every cycle). With the exact check of the FST files, the gate-level VCD equals the gate-level FST on every net the replay simulates.

**Per net.** A net is within 10 % when its density is at most 10 % off the replayed density, and within 2x when it is between half and twice. A net that is idle (density below 1e-9 per ns) in the replay and in the estimate counts as within both. A net idle in only one of them is in neither, and is counted on its own. The ratio is the estimate over the replay, for the nets that neither side leaves idle. `derived` is the 13472 simulated nets that are neither ports nor flop outputs and are at a distance from a given net; the other 143 simulated nets are constants (tie cells and what only they drive), idle in both, and are in the row `no given net` only. The first value of each pair is `loop_mem`, then `muldiv`:

| Nets | in 10 % | in 2x | ratio p50 | ratio p90 | replay idle, estimate not | estimate idle, replay not |
|---|---|---|---|---|---|---|
| (a) derived | 28.5 %, 25.5 % | 41.1 %, 41.5 % | 2.76, 2.37 | 35.3, 19.1 | 2642, 2827 | 0, 10 |
| (b) derived | 12.6 %, 11.6 % | 24.1 %, 22.8 % | 1.04, 0.72 | 29.1, 7.8 | 4385, 4359 | 198, 431 |
| (b) flop outputs (2053) | 23.3 %, 17.4 % | 30.7 %, 21.6 % | 0.33, 0.01 | 1.63, 1.07 | 1002, 1082 | 32, 41 |

The high quantiles belong to single nets (the 0.99 quantile of the ratio is 847 and 623 in (a)). The error weighted by the replayed density, the sum of the absolute difference over the sum of the replayed density, counts a net by its toggles: it is 4.86 and 3.62 for the derived nets of (a) and 1.85 and 1.41 for those of (b). The difference of the probability is small where the activity is given and large where it is not: its median over the derived nets is 0.0047 and 0.0047 in (a) and 0.039 and 0.041 in (b), its 0.9 quantile 0.135 and 0.154, and 0.379 and 0.360.

**Depth.** The level of a net is the most combinational cells on a path from a given net (a port or a flop output). In (a) the median ratio is 1.00 for the first four levels and the share within 2x falls with the level:

| Level of the derived nets | Nets | in 10 % | in 2x | ratio p50 | replay idle, estimate not | above one toggle per cycle |
|---|---|---|---|---|---|---|
| 1 | 594 | 92.9 %, 92.3 % | 97.8 %, 96.8 % | 1.00, 1.00 | 3, 5 | 0, 1 |
| 2 | 336 | 77.7 %, 71.7 % | 92.9 %, 87.5 % | 1.00, 1.00 | 2, 16 | 0, 0 |
| 3 | 304 | 60.9 %, 59.5 % | 83.2 %, 77.0 % | 1.00, 1.00 | 10, 21 | 0, 0 |
| 4 | 320 | 51.2 %, 52.8 % | 79.7 %, 70.9 % | 1.00, 1.00 | 21, 34 | 0, 0 |
| 5 to 8 | 2100 | 43.0 %, 41.4 % | 62.6 %, 60.3 % | 1.67, 1.65 | 207, 262 | 0, 0 |
| 9 to 16 | 2026 | 17.2 %, 12.2 % | 35.0 %, 46.4 % | 2.50, 2.03 | 158, 101 | 62, 122 |
| 17 and more | 7792 | 18.2 %, 15.1 % | 27.1 %, 26.3 % | 4.64, 3.99 | 2241, 2388 | 1296, 1319 |

A zero-delay net toggles at most once per cycle, so an estimate above one per cycle is wrong for the replay: 1358 and 1442 derived nets of (a), all at levels 9 and deeper but one of `muldiv`, at level 1. The replay has no glitches, so for deep arithmetic it is a lower bound of the toggles of the real circuit, and the error of the real power at the deep levels is smaller than the one shown. The bench also prints the table by the least cells from a given net. There 874 and 1081 of the nets one cell from a given net are idle in the replay and not in the estimate, against 3 and 5 at level 1, where the cell reads given nets only: those nets read a propagated net on another path.

**One step.** The error of (a) per level does not tell why it grows. Three causes are mixed in it: the error of the formula on one cell, the error that a cone accumulates from the cells before it, and the kind of cell or module. The one-step measure isolates the first. For each derived net it applies the formula of `power.report` (the transition density of the truth table of the driving cell [@najm-transition-density]) to the replayed probabilities and densities of the nets the cell reads, so no input is propagated, and compares the result with the replay. A check requires it to equal (a) on every net whose cell reads given nets only (level 1). The sums of the density over the 13615 derived nets, in toggles per ns:

| | replay | one-step | (a) |
|---|---|---|---|
| `loop_mem` | 84.3 | 107.8 | 487.8 |
| `muldiv` | 104.1 | 128.4 | 472.8 |

The random-input simulation found one step 2 to 36 percent too high; here the formula on exact inputs adds 23.6 and 24.3 toggles per ns, 5.8 % and 6.6 % of the 403.6 and 368.7 that (a) adds: the other 94 % and 93 % are accumulated along the cones. With exact inputs 67.3 % and 65.1 % of the derived nets are within 10 % of the replay and 85.2 % and 85.9 % within 2x (in (a): 29.2 % and 26.3 %, 41.7 % and 42.1 %), the median ratio is 1.00 and the weighted error 0.31 and 0.28 (in (a): 4.86 and 3.62). By level:

| Level | one-step in 2x | one-step weighted error | (a) in 2x | (a) weighted error |
|---|---|---|---|---|
| 1 | 97.8 %, 96.8 % | 0.072, 0.070 | 97.8 %, 96.8 % | 0.072, 0.070 |
| 2 | 94.0 %, 89.0 % | 0.173, 0.186 | 92.9 %, 87.5 % | 0.194, 0.205 |
| 3 | 89.5 %, 81.6 % | 0.167, 0.238 | 83.2 %, 77.0 % | 0.303, 0.389 |
| 4 | 94.1 %, 94.1 % | 0.062, 0.080 | 79.7 %, 70.9 % | 0.318, 0.454 |
| 5 to 8 | 85.0 %, 86.1 % | 0.239, 0.210 | 62.6 %, 60.3 % | 0.683, 0.684 |
| 9 to 16 | 90.3 %, 87.9 % | 0.204, 0.212 | 35.0 %, 46.4 % | 1.817, 1.453 |
| 17 and more | 81.7 %, 84.0 % | 0.412, 0.347 | 27.1 %, 26.3 % | 7.882, 5.748 |

The error of one cell stays between 0.06 and 0.41 at every level; the cumulative error grows from 0.07 at level 1 to 7.9 and 5.7 at level 17 and more. So depth explains the growth through accumulation: a net carries the error of the cells on its cones, not a larger error of its own cell. The same measure by module group, with the nets of each group in `loop_mem` and `muldiv` (the sums are in toggles per ns, `loop_mem` then `muldiv`):

| Group | Nets | replay | one-step | (a) |
|---|---|---|---|---|
| `multdiv` | 2335 | 14.7, 17.1 | 18.6, 21.0 | 201.4, 170.7 |
| `alu` | 956 | 12.7, 18.9 | 17.7, 24.7 | 81.0, 88.4 |
| nets of `ex_block_i` itself | 202 | 1.6, 1.9 | 2.0, 2.3 | 46.2, 35.6 |
| `if_stage_i` | 1800 | 23.0, 24.9 | 29.3, 31.5 | 60.0, 67.7 |
| the other 8 groups | 8322 | 32.4, 41.2 | 40.3, 48.9 | 99.1, 110.3 |

The execute block (the first three rows, 3493 of the 13615 nets) has 34 % and 36 % of the replayed density, 67 % and 62 % of the density of (a) and 74 % and 70 % of its excess. By cell type the largest excess of (a) in `loop_mem` is in `o21ai_0`, `nand2_1`, `fa_1`, `a21oi_1` and `nor2_1`; the sums of `o21ai_0` (1047 nets) are 10.5, 16.6 and 94.5, those of `nand2_1` (1224 nets) 10.3, 11.9 and 59.0, and those of `fa_1` (452 nets) 4.3, 7.0 and 47.0. The formula is high on exact inputs for the cells of arithmetic: the median one-step ratio of `fa_1`, `ha_1`, `xor2_1` and `xnor2_1` is 1.4 to 1.6 in `loop_mem`.

The measure does not separate two causes inside the error of one cell, and does not separate them in the accumulated part either. The formula assumes independent inputs and input changes that do not coincide. A cell whose inputs are correlated, or change together, breaks the first or the second, and a synchronous zero-delay run makes every change of a cycle coincide. On exact inputs 671 and 532 nets are idle in the replay and not in the one-step estimate (of the 2642 and 2827 of (a)): the cell never changes where its inputs do. The excess of (a) is not carried in from the leaves, which are exact: with them (a) still has 4.8 and 3.8 times the switching power of the logic of the replay. The measure does not tell how much of the accumulated 94 % is reconvergent correlation and how much coincident changes.

**Registers.** The register rule gives a flop output its density from the next-state function and the densities and probabilities of its inputs. In (b) those inputs are propagated, so (b) cannot tell the rule from its inputs. In (d) they are exact. By class of flop (the flops of the register file are the instances under `register_file`; an enable flop is an enable flop cell or has a next state that reads the output of the flop within four cells), `loop_mem` then `muldiv`:

| Flops | in 10 %, (d) | in 10 %, (b) | in 2x, (d) | in 2x, (b) | ratio p50, (d) | ratio p50, (b) | replay idle, estimate not, (d) | replay idle, estimate not, (b) |
|---|---|---|---|---|---|---|---|---|
| enable (1050) | 89.7 %, 89.5 % | 44.9 %, 33.7 % | 98.2 %, 97.1 % | 57.1 %, 42.0 % | 1.00, 1.00 | 0.64, 0.54 | 1, 1 | 294, 403 |
| plain (11) | 90.9 %, 90.9 % | 27.3 %, 27.3 % | 90.9 %, 90.9 % | 27.3 %, 27.3 % | 0.91, 0.92 | 0.00, 0.00 | 0, 0 | 6, 6 |
| register file (992) | 100 %, 100 % | 0.5 %, 0.0 % | 100 %, 100 % | 2.8 %, 0.0 % | 1.00, 1.00 | 0.02, 0.00 | 0, 0 | 702, 673 |

On exact inputs the rule is close: 90 % of the enable flops are within 10 %, the weighted error is 0.15, and the flops of the register file are exact. The low register densities of (b) (the median flop output is at 0.33 and 0.01 of its replayed density) come from the propagated inputs of the flops: 702 and 673 flops of the register file are idle in the replay and in (d), and are estimated active in (b). The switching power of the registers on exact inputs is +5.2 % and -1.6 % of the replay. The sign of the error of the rule follows the inputs: the random-input simulation found it 1.6 times too high for redrawn random inputs (0.02616 against 0.01592 simulated for the other enable flops). The measure finds no error of the rule that a correction would remove; what (b) shows is the cost of the propagated inputs, which is the error of the cones above.

**Power.** The error against the replay, relative, `loop_mem` then `muldiv`; the replay has 16.4 mW and 17.3 mW in total, of which the combinational logic is 3.2 mW and 4.2 mW:

| Group and part | (a) | (b) | (c) default | (d) |
|---|---|---|---|---|
| clock network, total | -0.0 %, -0.0 % | -1.4 %, -1.3 % | -0.2 %, -0.2 % | +0.0 %, +0.0 % |
| registers, internal | +1.3 %, +1.5 % | -0.5 %, -0.5 % | -0.5 %, -0.5 % | +0.0 %, -0.1 % |
| registers, switching | +0.0 %, +0.0 % | -14.9 %, -24.6 % | -41.0 %, -46.4 % | +5.2 %, -1.6 % |
| combinational, internal | +394 %, +299 % | +94 %, +52 % | +1.8 %, -16.4 % | +0.0 %, +0.2 % |
| combinational, switching | +383 %, +284 % | +118 %, +59 % | +17.2 %, -10.3 % | +0.0 %, +0.0 % |
| total | +77.0 %, +69.8 % | +21.3 %, +12.9 % | +2.1 %, -3.4 % | +0.0 %, -0.0 % |

The leakage of `power.report`, which reads state probabilities where the replay counts the cycles of each state, is within 2.8 % of the replay in every run and group (the combinational group of (b) is the largest, -2.8 % and -2.7 %). The macro and I/O groups are 0 on both sides. The propagation from exact leaves gives 4.8 and 3.8 times the switching power of the logic of the replay, and the register rule and the input default lower it, so the total of (b) and (c) is closer than the parts. The total of (c) is not evidence of a good estimate: its combinational error is +17 % for one program and -10 % for the other. With the flop outputs propagated and everything else exact (d), the switching power of the logic is the replay's (its nets are given), its internal power is within 0.2 % and its leakage within 0.5 % (the counts against the probability model), and the switching power of the registers is within 5.2 %.

**Reference tool, gate-level trace (i).** `read_vcd -scope ibex_tb/dut` on the VCD of the routed netlist simulated with the cell models (the simulation of the exact check, built with `--trace`). Both reads use one window, the one of the exact check: from one period before the first edge to the tick before the last. The tool annotates 58229 pins by name: 421 input and 394 output port bits, 7826 flop pins and 49588 other pins, and none is left unannotated. A Tcl loop prints the activity and the origin of every output pin on a net (15889 `ALL` lines) and of every input port (421 `PORT` lines). Every one of the 16088 simulated nets has a line with the origin `vcd`: 15954 by name (420 of them input ports) and 134 by the driver pin. The netlist names those 134 nets through an `assign` of an output port to a tie cell (`outputs_o[393]`), where the tool names the net `net70`; both have the driver pin of the same tie cell, and the step pairs them by that pin and compares them. A dumped name that no replay net matches by name or by driver pin fails the run; there is none.

The density of the tool equals the replayed density to 1e-5 relative on 16085 nets in both programs. Three names of one net (`outputs_o[216]`, `net393` and a net of the fetch FIFO) are one toggle off in both programs: the tool counts one toggle fewer than the trace on that signal, and reading to the tick of the last edge, one tick later, gives the replayed density (one run on `loop_mem`: 3.06372e7 per second). The cause is not found. The probability is within 0.0005, the three decimals that the tool prints (`0.500`), so this is an agreement to the printed precision. The step runs `power.replay` twice, once with `cell_counts` on and once off (`cell_counts = false`, the model of "Power of an instance" on the same exact activity), each with its `power.report`; the second replay costs a fraction of a second. Against the replay without counts the power of the tool is within 0.05 % in every group and part in both programs (the largest is 0.049 %, the internal power of the clock network), held to 0.1 % of the replayed power. Against the replay with counts it is within 0.06 % except two parts: the leakage of the combinational group (-0.45 % and -0.37 %, the total -0.24 % and -0.20 %) and the internal power of the combinational group of `muldiv` (+0.25 %). These are measured values of the bench, not limits of the tool. The tool weighs each `when` state of the leakage and each internal power group by the probability that the condition holds, computed from the duty of each pin as if the pins were independent (`evalBddDuty` and `findLeakagePower` in `Power.cc`), as the model does; the counts take the time in each state and the arc of each change from the replay. So the two agree on equal activity, and the counts differ from the model, and from the tool, by what the pins of one cell do together in the trace. The replay with counts differs from the one without by -0.01 % to +0.03 % in the internal power of the groups (-0.21 % in the combinational group of `muldiv`) and by +0.45 % and +0.37 % in the leakage of the combinational group, and equals it in the switching power.

**Reference tool, every line of its output.** Each line is in a class, and a line in no class fails the run. In both reads and both programs: 15889 `ALL` lines, 421 `PORT` lines, 323 `NONET` lines (an output pin on no net, such as the `clkload` cells; the netlist has 323 such pins), no `ALLERR` line (a pin the loop cannot read), 4504 `EP` lines, the `UNITS` line, 5 `Warning 198` (the black boxes of the filler and tap cells `fill_1`, `fill_2`, `fill_4`, `fill_8` and `tapvpwrvgnd_1`; any other warning, and a black box of another cell, fails the run), 58233 lines and 2 markers of the annotation report, 11 lines of the power table and 3 count lines. The 612 drivers that `report_parasitic_annotation` lists as unannotated are 267 input port bits, 21 flop output pins and 324 pins of other cells; the count the tool prints equals the lines it lists, and `Annotated 58229 pin activities` equals the pins the report lists and its summary. A net that two lines name, an `ALL` or `PORT` line that does not read, and a count that disagrees with its list also fail the run (none).

**Reference tool, RTL trace (ii).** The same read on the VCD of the RTL. It annotates 815 pins, the 815 port bits (421 input, 394 output), and no flop pin: the registers of the RTL are named `x_q` and the flops of the netlist `x_q_reg[n]`, so nothing else has the name of a signal. The 420 input ports that the replay simulates carry the replayed activity in both programs (density to 1e-5, probability to 0.0005), so (ii) starts from the same ports as (b). The other 57414 pins (7826 of flops, 49588 of other cells) are propagated or take the default; the dumped nets have the origin `clock` (10), `input` (143), `propagated` (15737) and `vcd` (420). Against the replay its density has the median ratio 7.6 and 2.7 over the derived nets, and 10.9 % and 10.3 % of them are within 10 %; its power is +263 % and +146 % in total, +2012 % and +851 % in the switching power of the registers, where (b), which starts from the same 420 ports, is +21 % and +13 %. The register rule and the propagation of the reference tool differ from ours ("Differences from the reference tool"); this measure shows their effect on a workload.

**Limits of the measure.** Two programs of 17716 and 16570 cycles on one design. The workload leaves a share of the logic idle (2642 and 2827 of the 13472 derived nets in (a), a fifth), and the error of an idle net is a property of the program. The zero-delay reference has no glitches. The depth and the level are the structure of the routed netlist. The one-step measure applies the formula of `power.report` to the replayed inputs of each cell, so it measures the formula as `power.report` evaluates it, not another method.

**What would change it.** The accumulated 94 % is the part to attack: the formula on exact inputs adds 6 % of the excess. A bound of one toggle per cycle changes 1358 and 1442 nets of (a) and not the median at levels 5 to 8, so it is no remedy alone. A method that is exact for reconvergent inputs, by small windows or by correlation of the inputs [@ghosh-switching-activity], is a decision of its own, to be measured with this step: the target is the share of nets in 2x per level and the weighted error of (a), with the glitch-free reference as a lower bound at the deep levels. Separating reconvergent correlation from coincident changes needs a measure that gives the formula the joint distribution of the inputs of a cell. The register rule is not changed by this evidence: on exact inputs it is close and of no fixed sign, and the low register densities of (b) come from the propagated inputs; with a trace the matched flops take their replayed values (a) and the rule is not used for them. A trace with the registers of the RTL under the names of the flops (a netlist with its register names kept) would let the reference tool match them, and (ii) would then start from the same values as (a).


## Serial parts and cost

The activity solution and the power evaluation run in parallel: the arcs, the levels, the components, the waves of a component, the instances and the sums. The results are the same at any thread count, and the tests compare them bit for bit at 1 and 8 threads. The serial parts are small beside the work:

- The Tarjan search on what is left of a component after the parallel trim and forward-backward steps, which is a part of the core of the largest component and grows with it.
- The copy of a finished component into the table of the design, once per component.
- The cut of a wave with fewer than 64 nets to evaluate, which is evaluated on the calling thread.
- The user values and the clock sources, a few entries.
- The SAIF match: the reader (one ordered stream), the walk over the instances of the file, the pass that gives each net to its first usable entry, the folds of the counts, the union-find of the module boundaries of a hierarchical design, and a few steps of `apply`. They grow with the file or the design and cost one record or one integer per entry or net, except the walk, which builds strings for each instance of the file; the classification, the tables, the pin counts, the supply nets, the lists and the fingerprint are parallel. The SAIF section gives the measured share of each.
- The lines of `nets_out` are formatted in parallel and joined in design order; the join and the write are as large as the output.
- The copy of the lists of instances into the report: 32 bytes per instance, as large as the output.
- The setup of the power run: the pin table (12 bytes per cell pin), the library cell of each instance, and the slews of the design-rule check, which are parallel by level but store about 5 ms per level serially.

On `ibex.minimal` the activity solution takes 60 sweeps, 0.15 s at one thread and 0.08 s at 8 threads (efficiency 0.67, 8 percent of the wall time on one thread). A ring of 1.05 million nets in one component takes 2.0 s and 0.65 s, with 16 percent of the time on one thread, which is the serial setup. The power evaluation of `ibex.minimal` takes 0.03 s and 0.007 s at 8 threads once the timer is ready; 450000 instances take 0.71 s and 0.17 s. These come from the measure tests of `sc-power` on a host with a load average of 20 to 31, so they are for the order of magnitude. Peak memory is the sum of the per-net and per-pin tables above plus, per thread, the largest unit of work: a chunk of at most 512 cost units of a component, or one instance with its condition tables of at most 4096 rows.

## Revisit when

- A library with operating conditions per corner is used: the voltage comes from the scenario.
- Vector activity of a workload exists: the defaults and the register rules are checked against it. The simulation above checks the method under its own assumptions only.
- A published rule for the correlation of slow inputs from cycle to cycle exists: it replaces the bound.
