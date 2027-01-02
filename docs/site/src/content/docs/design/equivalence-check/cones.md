---
title: One check for each cone
description: "How the equivalence check proves a design: a fixed register map, one claim of one step for each cone and a check of the reset phase, why that proves the netlist, what is trusted, and the measured cost."
---
The equivalence check proves an implementation (a netlist, or the Word IR of the frontend) against the RTL one cone at a time. It fixes what stands for each register of the RTL in a state of the implementation, asks one claim about one clock step for each cone, and checks that the correspondence holds after the reset. No claim needs the proof of another one, so all of them go to the proof engine `sc-prove` in one run and an open claim takes nothing else down but what reads it. The page speaks of the netlist; for the Word IR everything is the same. The code is `sc-equiv`, `src/cones/`.

The proof goes to the checker of `sc-equiv-cert` as a certificate ([The certificate](#the-certificate)). A bit is proved only when the checker accepts it, so a fault in `sc-prove`, in the search for the register map or in the choice of values can cost a proof but never hide a difference at a bit that gold defines. That gold defines the bit is shown by a run from reset that is replayed ([Bits that gold defines](#bits-that-gold-defines)).

## Why independent claims

Decision: every cone has its own claim for one step under a fixed register map, and only the [facts about flops](#facts-about-flops) need a search for a set that holds together. The alternative is one induction over the whole design, which takes the register pairs and all other relations as one set of lemmas and drops those that fail until the rest holds.

- A lemma that fails there, or runs out of conflicts, takes down the lemmas that need it, round after round. A claim here is decided once, and one that stays open costs only what reads it.
- Gold carries x through registers there, so the set needs "this register bit is not x" for thousands of bits, which is a question about reachable states of the RTL. Here a register of gold holds a 0 or a 1.
- Each round there covers the whole design. Here the work is a sum over the cones and runs in parallel.

Our measurement on `cva6.default` (10,499 output bits, a sky130 netlist of our synthesis with all flops paired): the joint induction proved no output within its work budget, and the claims prove all of them ([Evidence](#evidence)).

A model checker that searches for an invariant of the whole design does not close the gap either: rIC3 1.5.2 [@ric3-cav25] got 60 minutes for each of two frontend checks. It decided 0 of 73 outputs of `cvfpu.full` and 0 of 394 of `ibex.full`, with a peak of 10 GB and 7 GB for the whole run.

## The claims

Let $n$ be a state of the netlist and $i$ the inputs. The map $M$ gives each gold register bit that a cone reads a flop of the netlist, the complement of one, a constant, or nothing. Several gold bits may name one flop, so a register that synthesis merged or found constant is an entry and needs no lemma.

A flop $c$ of the netlist can have an entry $E_c$ too: another flop, its complement or a constant, which has no entry itself. The states $n$ are then those in which every such flop has the value of its entry. Synthesis can prove that two registers are equal in the reachable states, keep both and read one for the other. No map from gold to the netlist says that.

A certificate can also say that a group of flops holds one of a few values, for example those of an enum type. A claim that needs it is made for the states $n$ in which these facts hold ([Facts about flops](#facts-about-flops)).

Gold is encoded with registers that hold a 0 or a 1 (`sc_equiv_model::step`). A bit is a value $v$ and a literal $u$, "undefined", which is 1 only for an x that starts inside its own cone. With $s = M(n)$ the claims, for every $n$ and $i$, are:

| Point | Claim |
|---|---|
| gold register bit $r$ that a cone reads | $u_r(s,i) \lor v_r(s,i) = M_r(\mathrm{next}(n,i))$ |
| flop $c$ of the netlist with an entry that a cone reads | $\mathrm{next}_c(n,i) = E_c(\mathrm{next}(n,i))$ |
| fact $J$ about flops that a cone reads | $J(\mathrm{next}(n,i))$ |
| output bit $o$ | $u_o(s,i) \lor v_o(s,i) = o(n,i)$ |
| enable and value of a three-state output bit | the same for the drive, and for the value where gold drives |
| input bit of a library cell that is not modelled | as an output bit; both sides read the same free cell outputs |

A gold bit without an entry is a free variable: a claim that holds, holds for each of its values. Such bits are counted and named (`EQV0035`).

An undefined bit of gold is a free input of the graph, one for each bit that an x constant or a slice outside its value makes, and one for each bit of a sum, a product or a quotient with an operand that can be undefined ([Arithmetic on an undefined word](#arithmetic-on-an-undefined-word)). So a claim is a claim for every value of these bits, and a proved one says that no value that has no meaning reaches a defined bit. `EQV0036` names a claim that fails for this reason: it is a defect of the encoding of gold. A claim that nothing proves this way is asked again with [chosen values](#chosen-values).

The set of points is bookkeeping that no solver sees. The checker does not take it from the search: it collects the points from the graph and the register map.

## The base

The points say that a step keeps the map. The base says that the map holds after the `equiv.reset_steps` steps with the resets active, from every start of the netlist. A gold bit without an initial value starts at what its entry says, the start of a flop or a constant (the rule "paired start" of [Semantics](/design/equivalence-check/semantics/#state)); every other bit has its initial value or any value.

The choice is sound because the claim is that for every start of the netlist some start of gold has equal outputs. The start $s_0$ that shows it has the value $M_r(n_0)$ in each bit $r$ without an initial value and with an entry:

- It is a start that gold may have. A bit with an initial value has no choice, and neither has a bit with an x in it.
- It depends on the start $n_0$ of the netlist and on the map only. A bit has one entry, so it has one start in every claim, every output and every step.
- The runs that show that gold defines a bit ([Bits that gold defines](#bits-that-gold-defines)) have the same starts. So a start that makes an output undefined does not hide a difference behind it: the bit does not count as compared.

Nothing chooses the start of a flop: the claim is about every start of the netlist. So an entry of a flop holds at the start only when both sides start at one constant, and after that by its claim.

The phase is taken step by step. With an asynchronous reset or several clocks a step can be without an edge ([Several clocks](#several-clocks)). $H$ is the set of register bits, flops with an entry among them, for which the map holds, and of the facts that hold.

1. A register bit, a fact or a cell input whose point is proved and reads bits of $H$ only holds after the step. Nothing is asked. A point that is proved only for the states of the facts needs the facts that it reads in $H$ too.
2. For every other one the claim is asked on logic unrolled from the starts.
3. A register bit that is not proved leaves $H$ and carries its own logic on, with the value of the netlist where it is undefined.

After the phase every register bit and every fact that a cone reads must be in $H$. It is not enough to check the entries that no start satisfies: a register can read a wrong start in the first reset step and keep the result. The inputs of cells that are not modelled are compared in every step of the phase, because their later outputs depend on what they were fed.

With chosen values the phase follows the run of gold that takes them: in every step the same functions, on the state and the inputs of that step.

## Several clocks

A run can have several clocks and both edges of each. Decision: a netlist is proved for **every order** of the clock edges, also for several at once. No frequency, phase or relation between the clocks is given or used. A netlist that needs one is undecided.

**The claim.** A *clock event*, in this section an event, is an edge of a clock port that a register of gold or of the netlist is on. A step is any set of events, also the empty one. The graph of the step has a free input $t_e$ for each event $e$, and a register on $e$ has the next value

$$
\mathrm{next} = \begin{cases} \text{reset value} & \text{asynchronous reset active} \\ F & t_e = 1 \\ \text{stored value} & t_e = 0 \end{cases}
$$

where $F$ is its next value in a run with one clock: data, enable, synchronous reset and clock gate, all read before the step. The points and their proofs are those of [The claims](#the-claims) on this graph. So each claim is about every set of events, like about every input.

**Why it is sound.** The theorem below is about any graph of a step and any run of steps. Here a run is a sequence of sets of events with inputs, in any order, and the points say that every such step keeps the map. Nothing else changes, and every case that seems to need a rule about clocks is a claim that fails for some set:

| Case | What happens |
|---|---|
| A flop of the netlist on another clock or edge than its register | The set with one of the two events makes the next values differ. Where they are equal for every set, the flop is right. |
| Asynchronous reset | It acts in a step without an event too, and the output shows the reset value at once. A flop with a synchronous reset has the same $F$ and fails in the step without an event. |
| Clock gates | Their enables are in $F$, from any clock: the latch of the gate has the value from before the rising edge. |
| Two flops with one entry, facts about a group of flops, on two clocks | A set that moves one of them fails the point, unless the values are equal all the same. |
| Constants, bits without an entry, paired starts | They need no clock. A gold bit has one entry, so it has one start. |
| Chosen values | A value reads the state and the inputs of the design, never an event (the checker refuses one that does). |
| Outputs | They read no event and are compared for every state and input, so between two edges too. |
| Cells that are not modelled | Their inputs are compared in every step, with or without an event. Their outputs depend on the edges at their clock pins too, so each clock pin has to have the same clock in both designs ([Clocks at pins and ports](#clocks-at-pins-and-ports)). |

A rule that compares the clock and the edge of a register with those of its flop, and keeps the claims of a run with one clock, is not enough. The second row shows why: with `q <= rst ? 0 : d` once with an asynchronous and once with a synchronous reset, and all readers of `q` masked by the reset, no such claim fails, and a pulse of the reset between two edges makes the two designs differ.

Both edges of one port in one step are more than a clock can do. The proof covers them. A run that shows a difference has none (see below).

**Moments.** A step is a moment: a set of edges and nothing before the next one. All registers that take a value at one moment change together, whichever edges come then. This is an assumption ([Limits](#limits)).

**Inverters.** The inverse of a clock has the edges of the clock with their directions swapped, so each clock net has a phase. A register on it waits for the edge that the phase gives. A gate on the inverse of a clock is a gate like any other: its latch is transparent while the inverse is low and holds the enable from before the inverse rises, so the enable of the step with the falling edge of the port.

**The closing edge of a gated clock.** A gated clock goes back with its clock when the enable was 1 at the edge that opened it. At the closing edge an input or another register can have changed the enable, so the enable of now says nothing. What says it is the latch of the gate. So each gate whose closing edge is used gets a register $H$, on the edge at which its clock rises, with the enable $E$ as its next value. With $c$ the clock of the gate:

$$
\text{the gated clock rises when } c \text{ rises} \wedge E, \qquad \text{and falls when } c \text{ falls} \wedge H
$$

A gate can be on the inverse of a gated clock. Then $c$ rises when the gate before it closes, by the same rule, and $H$ keeps its value when that edge does not come. $H$ is a register of the design from there on. It has a point and an entry like every other one, and no initial value, because nothing writes a latch before its first edge. The two edges of a port never come at one moment, so $H$ was written at an earlier moment than it is read here. The two sides need not have the same gates: a netlist that keeps the old enable in a flop has the entry of $H$ there. `rules/clock_nets.rs` of `sc-equiv-model` compares every way of at most three inverters and gates, with a register on each edge at its end, with a simulation of half cycles.

**The reset phase.** It assumes one thing: each event comes at least `equiv.reset_steps` times while the resets are active. Nothing is known about the order, so the phase cannot be taken step by step. The register bits and flops with an entry and the facts are its *members*. The set $H$ grows by a rule that needs the counts only (`sc_equiv_cert::cones::order`). All questions are about one step from any state in which the members of a set hold, every other one has any value of its own, and the resets are active:

1. $S$ is the largest set of members that hold at the start and that every step keeps. They hold all along. The cell inputs are compared in every step, so they have to hold with $S$ alone.
2. A member whose claim reads several events, or none, is in $H$ when any step makes it right from $S$ and every step then keeps it.
3. For each event $e$ there is a chain $L_0 = S \subseteq L_1 \subseteq L_2 \dots$ of members on $e$. $L_k$ has those that a step with $e$ makes right when $L_{k-1}$ holds before it, and from $k = 2$ on the members of rule 2 too, as long as every step keeps all of $L_k$. They hold from the $k$-th time of $e$ on: before it $e$ came $k-1$ times, so $L_{k-1}$ holds, whatever else happened. For $k \ge 2$ there was a step before, so the members of rule 2 hold as well.

After the phase $S$, the members of rule 2 and each $L_N$ hold. The check reports the length of each chain, which is the number of times that $e$ has to come (`EQV0041`, and `clocks` in `verdict.json`).

A chain stays on one clock. A member on clock $a$ that waits for one on clock $b$ does not hold for any $N$: all edges of $a$ can come before the first one of $b$. One count for a chain through both would be wrong. Such a member stays open, and what reads it is undecided.

The order of the questions does not matter for the soundness, and the search and the checker run the same code for it, each with its own way to ask.

**One clock.** Without an asynchronous reset in the two designs nothing changes between two edges of one clock. Then every step has the edge: there is no $t_e$, and the graph, the claims and the certificate are those of the sections above. With an asynchronous reset in one of them a step has the edge or none, with the free input $t_e$ of this section, because the reset acts between two edges too. So a synchronous reset in place of an asynchronous one fails the claim of its register, also when the reset masks all readers. A list of clocks with one in use gives the same proof as that clock alone.

The claim of a register bit, of a flop with an entry and of a fact is proved in two halves, for $t_e = 1$ and for $t_e = 0$ (`Design::halves`). The input has no other value, so together they are the claim. A compared bit reads no $t_e$ and has one. The first half is the claim of a run in which every step has the edge, with the same logic, so its proof does not get harder. The second one compares the asynchronous resets and the stored values, and folding decides nearly all of them. One claim with a free $t_e$ is the same statement, but its multiplexers stand between the registers and their arithmetic: with it 26 claims behind the multiplier of `ibex.full` and 40 of `cvfpu.full` stayed open.

The encoder adds the input $t_e$ and the logic for $t_e = 0$ after everything else (`split` in `step.rs`). So all logic of a step with the edge has the variable numbers that it has without them. The search draws its patterns by these numbers, so it takes the same course for these claims.

**The reset phase of one clock** stays step by step. With one event the order is known: the phase has `equiv.reset_steps` edges, with any number of steps without one before each of them. The rule for several clocks would lose proofs here. It knows that two registers agree and not which value they have, so a register that is constant because the reset holds a state machine in one state would stay open.

Before each edge the check adds the states that steps without an edge lead to (`design/between.rs` of `sc-equiv-cert`). The states before an edge are those in which each flop has its value, a function of the starts and the inputs, and the members of $H$ agree with their entries. A step without an edge leads to one of them again when

1. each flop with a value of its own keeps it: with $t_e = 0$ and the resets active its next value folds to that value. A flop without an asynchronous reset does, and one that has its reset value while its reset is active. A flop with an entry has a value of its own too when no claim is about the entry, because nothing proves it;
2. each member of $H$ stays one: its proved claim, taken at $t_e = 0$, reads members of $H$ only, or its two sides are one literal. A member outside $H$ counts as read also when its value is a constant, because the claim says nothing about it.

A flop that fails 1 gets more values, by a variable $f$ of its own. When such a step can only clear the flop, as an asynchronous reset to 0 does, its value $q$ becomes $q \wedge f$; when it can only set it, $q \vee f$; else it becomes $f$, any value. A step without an edge leads from one of these values to one of them, because after it the flop is still at most (at least) $q$. The first two forms keep what $q$ has to do with other flops, which a right netlist can need. A member that fails 2 leaves $H$ and has any value. Then the test is made again, until nothing changes. This is sound: the states only become more, so what is proved about them holds for those that a run can reach, and at the end no step without an edge leaves them, so by induction they are all states before the edge. It asks the solver nothing. After the first edge a register with an asynchronous reset has its reset value in most designs, and nothing is added any more. A netlist that is right only by a relation of several flops that such a step changes can need an edge more than with an edge in every step.

**A run that shows a difference** is one of clocks that can be: the edges of one port alternate. The miter holds the level of each port with both events and drops an edge that does not fit, and its reset phase ends when each event came often enough, in the order of the run. The search takes the events of a run all together, at random, one at a time or each at a rate of its own. `equiv/cex/b<i>.clocks` lists the edges of each step of a trace, and the waveform has a signal for each.

### Known selectors

A test multiplexer on a clock is a wire when the run holds its selector (`equiv.constants`) or the design ties it. So a clock is followed through logic whose other operands are known: a conditional and a `case` hand on the clock of the item that the selector takes, an `and` with 1 and an `or` with 0 the clock, an exclusive or with 1 its inverse. This covers the multiplexer cell of a netlist too, whose function is made of these. Known is a constant of the design, a held input, and what the tables of the operators give from known bits (IEEE 1800-2023 11.4.7, 11.4.8, 11.4.11 [@ieee1800-2023]). The output of a register is never known, and an operator that the rule has no table for gives a bit that is not known, so the rule can miss a clock and not take a wrong one. The result is about the held value only, and `EQV0028` names it. `rules/clock_nets.rs` holds 6,000 random networks of clocks, data and known bits to their truth tables.

### Clocks that are read as data

Logic can read a clock: an output that is `clk & en`, a register that samples one clock with another. A clock port $p$ that something reads has a free input $\ell_p$ in each step, its level, one for both designs. It is tied to no edge.

- **Outputs.** The points hold for each state and each level, so for what an output shows before an edge, after it and between two edges.
- **A register on another clock** samples the level that the port has then. That is a value of $\ell_p$.
- **A register on an edge of $p$ itself** reads $p$ while $p$ changes. In a simulator a direct read gives the level after the edge, because the change of the clock is what starts the process, and a read through an assignment can give either one: active events have no order (IEEE 1800-2023 4.7, 4.8 [@ieee1800-2023]). The free level covers both.

All readers of $p$ get one level at one moment, in both designs. This is an assumption ([Limits](#limits)).

A step with one clock can be without the edge when something reads the level, as with an asynchronous reset.

The enable of a gate must not read the level of the clock that the gate is on (`EQV0369`), through logic, the asynchronous reset of a register or a cell that is not modelled. The latch follows its enable until the edge, so it holds the enable for the level before it, while another reader can have the level after it.

**A gated clock** is the level of its clock and what the latch of the gate shows, $\ell_c \wedge q$. The latch follows the enable $E$ while its clock is low and holds it from the rising edge on (IEEE 1800-2023 9.2.2.3 [@ieee1800-2023]). So between two edges $q$ is the state $H$ of [the closing edge](#several-clocks). At the opening edge itself it is not. Take a register on `clk` that reads `gclk`, with `gclk = clk & q`:

1. Before the edge `clk` is 0, the latch is open and $q = E$. `gclk` is 0.
2. `clk` changes to 1. Now the processes that wait for it are active events: the one of the register, the one of the latch, whose condition is false so that $q$ stays $E$, and the assignment of `gclk`. They have no order (4.7).
3. The register can run before the assignment and gets 0, or after it and gets $E$ of the state before the edge. $H$ gets this value at this very edge, so $H$ itself still has the enable of the edge before.

So a reader at the opening edge gets $\ell_c \wedge E$, and every other one $\ell_c \wedge H$. Which one it is follows from the step, but a compared bit may read no edge. So the latch is

$$
q = \begin{cases} H' & w_e = 1 \\ H & w_e = 0 \end{cases}
$$

with $H'$ the next value of $H$ at this edge, the same signal that $H$ loads, and with one more free input $w_e$ for each edge $e$ of a port at which gates open. All latches of this edge and both designs share it. A pair of $\ell$ and $w$ that no edge gives, such as $\ell = 0$ with $w = 1$, is a claim about more than there is. It can cost a proof, and it never gives a wrong one. With $H$ alone this netlist is `equivalent`, and wrong: a flop that takes the enable at the rising edge, and `clk & flop` in place of the gate. At the edge gold can read the enable of now, and the netlist reads the one before. It is undecided. Where only an output or another clock reads such a netlist it is right, and it is undecided too.

**A run that shows a difference.** The miter has the level of the port and no free one. A reader at an edge of the port gets the level from before or after the edge, by an input of the miter for each side, and a latch follows its enable only for a reader that gets the level after the edge that closes it. A bit is compared in the steps without an edge of such a port, where the level is one value. The check of a run ([Verdict](#verdict)) leaves these inputs free, for each side alone and in each step. So a bit is `different` only when it differs for every reading that the standard allows. A netlist that reads the inverse of the clock at an edge of this clock is undecided for this reason: each side can get a 1.

### Made clocks

A *made clock* is a net that clocks something and is no clock of the run: the output of a register (a divider), of logic (a choice between clocks whose selector is not known, a gate without a latch) or of a cell that is not modelled. Its *root* is the bit behind the wiring and the inverters. From there on it is a clock like another one, with phases, gates and their registers $H$. Its value is its logic, a function $c(s,i,\ell)$ of the state, the inputs and the levels of the ports. What reads it as data reads this value.

**The claims.** A made clock $k$ has two events, $t_k^+$ and $t_k^-$, free inputs of the step. Both designs share them when gold has a clock $c_g$ and the netlist a clock $c_n$ that may be one. For each such pair:

| Claim | |
|---|---|
| value | $u(s,i,\ell) \lor c_g(s,i,\ell) = c_n(n,i,\ell)$ |
| defined | $u(s,i,\ell) = 0$, with $u$ the rail of $c_g$ |
| ports | both read the levels of the same ports, or of none (structure, no question) |

Decision: the pair is written as a cell that is not modelled. Its input pins are the first two claims and its outputs the events. What a cell needs is what a shared event needs, so the checker has no rule for made clocks: the pins are compared in every step of the reset phase, with $S$ alone when the edges have no order, and what reads an output rests on them. A cell that is not modelled and that is on a made clock has the two claims among its own pins, because its outputs rest on its clock. A register on $k$ reads no event of a port. So with one clock port a step without its edge can change it ([the reset phase](#several-clocks)), and with several it is a member of rule 2. A register that needs an edge of a made clock in the reset phase stays open: a divider that its reset holds has none.

**Why it is sound.** Take a run of moments. The two states before a moment are related by $M$, so by the claims every made clock has one level in both designs, for the levels of the ports before the moment and for those after it. Let some set of events happen in both. The points hold for every set, so the states after it are related again, and so are the levels of the made clocks. An edge of a made clock is a change of its level. So the two designs have the same edges at the same moments, whatever gives a change: an input, the level of a port, a register, or another made clock. The sets of events are the same in both, which was to be shown. This needs no relation between a made clock and the clock that it comes from, so nothing is used of it: a proof is about a divided clock with edges at any time, which is more than there is. It can cost a proof and never gives a wrong one.

**The order.** A divider and a data register can change at one edge. The process on the divided clock then runs before or after the data register has its new value (IEEE 1800-2023 4.7 [@ieee1800-2023]). In the step the first is the set with both events, and the second is the event of the made clock in the next step. Both are there, for each made clock on its own.

**A clock that gold leaves undefined.** In a simulator a change from 0 to x is a rising edge (9.4.2, Table 9-2), and in a chip it is an edge or none. The claim about the value alone would let gold choose x so that the clock is that of the netlist. So a clock that gold can leave undefined is undecided, and the open claim has its name. A register holds a 0 or a 1 in the step, so this is about an x in the logic of the clock. A divider without a reset has its [paired start](#the-base).

**Which clocks are a pair** is a guess (`cones/made.rs`): two roots with a name in common, of a register, a port or a net, and for the others the same value, or the opposite one, in 256 random states that the names of the registers relate. Several clocks of one design can be one of the other. A made clock without a partner (`EQV0045`) has events that only its own design reads. The claims about its registers then fail, unless the edge makes no difference. A netlist with an enable on the first clock in place of a divided one is such a case. It is undecided.

**The third claim** follows from the first one for settled values: a clock that depends on a level depends on it in both designs. It refuses a netlist in which a level is read and cancels.

**The enable of a gate** on a made clock must not read this clock or the levels that make it (`EQV0369`), for the reason given for [the level of a port](#clocks-that-are-read-as-data).

**A run that shows a difference.** With free events a run could have edges that no divider makes. So the runs are those of the miter, and each side makes the edges from its own clock (`miter/made.rs` of `sc-equiv-model`). $\mathit{seen}$ is the level after the last edge, and $\ell'$ are the levels after the edges of the ports in this step:

1. When $c(s,i,\ell') \ne \mathit{seen}$ the edge comes in this step. So a change that the level of a port gives comes with the port, before any register changes. One that a register gives comes in the next step.
2. The change that a register makes in this very step may give its edge in this step already. That is the other order. An input for each edge asks for it. The next step tells whether the change did come, and a run in which it did not is none.
3. While a clock waits for its edge no port has one, and no bit is compared.
4. In the first step a clock may have the edge from x to its value or not, by an input too.

The cover model has the first order only, and it runs gold alone: one run is enough to show that gold defines a bit.

The check of a trace leaves the inputs of 2 and 4 free, for each side. So a bit is `different` only when it differs for every order. For this the trace gives each step with an edge of a port steps without one before and after it, with the same inputs, as many as there are made clocks and one more, so that every order comes to an end before the next edge or input. An order that does not come to an end counts as one without a difference. Two cases have orders that the rules above leave out, and no difference is shown there: a clock that depends on registers of a made clock and of another one, or on itself, and a run after an asynchronous reset has begun again at a register that a made clock depends on.

These runs are random. The directed search on the step ([The search for a difference](#the-search-for-a-difference)) has no edges of made clocks, and is not used for a design that has them.

### Clocks at pins and ports

A clock pin of a cell that is not modelled and an output port show the whole wave of a clock. A wave has four parts:

1. the port that it comes from,
2. its phase: whether it falls when the port rises,
3. for a clock behind gates, the edge of the port that opens them,
4. the enable $E$, the and of the enables on the way, 1 without a gate.

The first three are structure. They have to be the same in both designs, or the run is refused (`EQV0365` and `EQV0366` for a pin, `EQV0367` for a port). A clock without a gate fits each gate edge. The fourth is a claim, $u_E \lor v_E(s,i) = E(n,i)$, for each pin and port that is behind a gate in one of the designs.

With all four the waves are equal. The latch of a gate holds the value that $E$ has right before an opening edge until the clock goes back, and the claim is about every state and every input, so about those before each opening edge. So the net rises at the same edges in both designs, and it goes back after each of them. The claim about a pin is one of the inputs of the cell: it is compared in every step of the reset phase too, and what reads an output of the cell rests on it. So both cells see equal edges and equal data from the start, which is what the shared outputs need. The claim about a port is one of an output: it holds for each opening edge after the reset phase, with the edge back that follows. Where gold leaves the enable undefined, the netlist may have the edge or not, like for a data bit.

The claim asks more than the wave needs, because the enable counts at the opening edge only. A run that shows a difference has to have this edge in its last step: the miter compares the enable of a clock in the steps with the edge that reads it.

One assumption is left. A gate whose clock is high at the very start holds a value from before the run. Its first edge back can come in one design alone. The checks take the start of a cell as equal in both designs, so this edge counts as a part of that start.

## Chosen values

Where gold is x the netlist may take any value, so gold may take a value too. Synthesis picked one, and a gold with the same value shares its logic with the netlist: the operands of a sum are equal in every state, and two sums are one word. With free values they are equal only where gold is defined, and the proof engine does not prove two multiply-adds equal under such a condition.

So when no claim fails, one that stays open is asked again with more effort: with all [carries inside the words](/design/frontend-and-synthesis/equivalence/#the-self-check) for free values, and then with (in the other order when the implementation [has free values of its own](#free-values-of-the-word-ir)) a function $c_k(n,i)$ of the state of the netlist and the inputs in place of each undefined bit $k$ that has one:

- **What it says.** Let $\kappa$ be these functions. A claim with them says that $u \lor v = o$ holds in the run of gold that takes the value $c_k$ at each undefined bit, and the value of the netlist in a register whose next value is undefined. A claim for free values holds for $\kappa$ too. So when each claim is proved in one of the two ways, all hold for $\kappa$, and the theorem below is about one run of gold: its second reading, gold that chooses its undefined bits, needs nothing more.
- **Why it is the same claim where the encoder is right.** The encoder has two properties: (a) no literal $u$ depends on an undefined bit, and (b) $u$ is 1 wherever $v$ depends on one. With (a) and (b) neither $u$ nor a defined value changes with $\kappa$, so the claim with $\kappa$ is the claim for all values. Both are needed: with $v = 1$, $o = 0$ and $u$ itself an undefined bit, the value 1 would prove a wrong netlist. The encoder is trusted already, and its tests compare both for random modules (`check_fills` and `check_fills_against_none` of `sc-equiv-model`, the second one against an encoding without these inputs). What is lost is a second look at each design.
- **What the checker refuses.** A value for an input that `step.claims` does not list as an undefined bit: a claim about less than all inputs would be wrong. A value for a bit that the netlist reads. Two values for one bit, because there is one run. A value that reads anything but register bits of the netlist and inputs of the design in the same step: no undefined bit, so there is no cycle, no output of a cell, no register bit of gold, no edge of a clock. A value that reads a flop with an entry: the claims about one step read the entry in place of the flop, and the reset phase reads the flop itself. Where nothing proves the two equal, because no claim reads the flop or the entry does not hold yet, one undefined bit would have two functions, and the argument needs one.
- **The reset phase.** The bits of $H$ need no question after a step whose claims are proved: these claims hold for $\kappa$ on every state and input, so on those of the step, with the resets active. A bit outside $H$ carries its value of the run with $\kappa$, which is the value of the netlist where it is undefined. A claim that is asked is asked for free values of the step first and then for $\kappa$.
- **Leaks.** For all claims that read a bit with a chosen value the check compares gold and its rail $u$ with the chosen values and with random ones, on 1024 random inputs and states: half of them states of the map, half any state of gold, as the reset phase has them. A defined bit or a rail that changes is `EQV0036`, an internal error, and nothing is proved. This is simulation, no proof.
- **How it is reported.** The number of these claims, by the checker, with those of the reset phase that read a chosen value of an earlier step, is in the summary, in `verdict.json` and in the counts, and `equiv/points.tsv` marks each. A run without one says nothing.

The values are found by simulation (`cones/fill.rs`): a constant, one of the rows of an array read, or a tree over the low bits of its index, whichever makes the most signals of gold equal to a signal of the netlist. They are not trusted.

Each place is judged for the present values of the others, and places can depend on each other. When gold reads $p \oplus q$ of two undefined bits and the netlist has 1 there, each of the two has to leave 0 while the other one is 0, and to leave 1 while the other one is 1. Changed together they never come to an end, and what they are at the last round is chance: the random patterns decide it. One such bit is enough to lose claims. It gives a word of gold another function than the word of the netlist, the proof of the two words fails, and every claim above them is left to the solver. So the search of one level of places works like this:

1. All places are judged against one simulation.
2. Of those that another value is better for, a round changes the ones that have no gate in common, those that gain the most first. Such changes are worth together what they are worth alone.
3. A round counts only when more signals of gold match than before. Otherwise it is undone, and its changes are tried one at a time, those that gain the most first. A change that does not pay alone is left out until something changes in the gates above its place.

A place is judged on 2,000 gates above it at most, and two places can meet behind them. Step 3 is for these. The matches grow with each step that counts, so the search ends by itself, and at its end no change that it knows pays. A bound of 256 simulations for each level is for the cost only. `undefined-trials` in `stats.json` is the number of rounds and single changes that were tried, `undefined-unsettled` the number of places that another value looks better for at the end of their level. The second one is 0 for a search that came to a clean end.

### Free values of the Word IR

A netlist has a constant or a row where gold is x. The Word IR has not decided yet: an `undef`, an array read past the end and a select that is not one-hot are free values of the implementation, inputs of the graph that only this side reads. A claim holds for each of them. No constant and no row makes the two sides equal there, so the operands of a multiply-add behind an array read differ, and the two sums are no longer one word.

So gold takes the value of the implementation: $c_k$ is a signal of it, a function of the state, the inputs and the free values. That is a value like the others. The free values are inputs of the same step, gold follows the run of the implementation that has them, and the checker refuses only what is in the list above. The signal is the one that a gate of gold above the undefined bit stands for. The search follows the bit from reader to reader while there is one only, up to a gate that is

1. the next value of a register, a compared bit or a port of a module with the same instance path and name on both sides (`Step::nets`), or else
2. equal to a signal of the implementation when all undefined bits and free values are 0, and when all are 1. Several reads of one array can agree there. Then the simulation decides, first for the bits of a word together and then bit by bit.

The undefined bits of all arms below such a gate take the one signal. For this each bit of `{58{1'bx}}` is an undefined bit of its own: wiring that reads constants only is folded before the encoding (`fold_known` in `seq.rs` of `sc-equiv-model`), in a check against the Word IR. The same step makes a choice whose arms are one signal a copy of it, except where the choice reaches a case label and the signal has a constant x: there the x is an unknown value only as long as the choice is one (`c ? 1'bx : 1'bx`, [Semantics](/design/equivalence-check/semantics/)), so both checks read the label in the same way.

**Outputs of memories.** A signal of the implementation can read the output of a cell that is not modelled, and no value may ([Chosen values](#chosen-values)). A read of a memory with an index past the end is an example: the implementation has the row in the same signal as the free value. Then the value is that signal with 0 in place of all that a value may not read (`Nets::cut`). It is another function than the signal, and one that the checker takes. It is right wherever the signal reads no memory for the states in which gold is undefined, and there an implementation mostly has a free value only. Where it is wrong the claim stays open.

**Patterns.** Random values seldom match the label of a `case` over a word of 32 bits. All outputs of a decoder are what its default gives then, and more signals agree with a gate than one bit looks at. A bit that is undefined where two labels match is not seen at all. So three of four words of the patterns have values that gold asks for: what has to be 1 on the way from an undefined bit to its first gate with several readers, and the 8,192 conditions of gold with the most readers. They are followed back as for [the runs of the search for a difference](#the-search-for-a-difference), but within one step, with each register bit as an input, and what makes a select so is asked too: the opcode of a processor comes from the line of a cache whose tag is the address. Each set of values is in at most four patterns. The other words stay random.

Two things that the simulation cannot tell apart are decided by the structure:

- **One word.** A bit like "the operand is a zero" is 0 in nearly all states but for its free value, so the ones of all operands look alike. The bits of an array read are a word, and so are the free values that the Word IR has for it: their inputs come one after the other. Of the signals that agree, those of the word that fits the most bits come first. Up to 32 signals are looked at for a gate, and 8 are tried.
- **Gates that alone see the bit.** `outside and v` has a partner in the Word IR for each free value `v` behind a table with this index, the right one or not. So the gates with one reader do not count as a match where a bit can take a signal. What is read in several places, or compared, does.

### Arithmetic on an undefined word

When an operand of `+`, `-`, `*`, `/` or `%` has an undefined bit, the whole result is undefined. The value that the circuit gives there is a function of the operands, and not every function: `2**(k - 1) - 1` is `2^n - 1` for each value of `k`, and the Word IR has a table there with a free value for each bit. No value of `k` makes the two equal, so sums behind them are two different sums in this state.

So each bit $v$ of such a result with the rail $u$ is $v \oplus (u \land f)$ with a free input $f$ of its own (`Fills::arith` in `blast/fill.rs`):

- With $f = 0$ it is what the circuit gives. That is the value where nothing better is found, and it costs nothing in a claim with chosen values: the gates fold away. It is the right one where the Word IR computes the sum too.
- With $f = v \oplus w$ it is $w$ where $u = 1$, for any signal $w$ of the implementation.
- Where $u = 0$ it is $v$ for each $f$, and $u$ is made before $f$ and does not change. So the two properties of [chosen values](#chosen-values) hold for the result as they do for its operands, and nothing about the circuit is needed for that but that $u$ is the rail of this bit. A sum of several terms that is built as one tree has the inputs at its root only, because no value inside the tree has a reader. A product that is cut to its low bits has them on these. `/` and `%` share one divider, and the inputs come behind it, for each of the two its own. A register holds a 0 or a 1 in the next step, and the claim about its next value has $u$ in it.

A bit whose rail is the constant 0 has no such input, and neither has a quotient that only a division by 0 makes undefined. A shift by an undefined amount and a comparison have none: no design here needs one. The checker does not know where an undefined bit comes from. It reads the list of these inputs in `step.claims`, which the encoder writes, and holds each value to the rules above.

## Facts about flops

Synthesis can use that a register never holds some values. A state register with the values 0, 1 and 2 is an example: the netlist reads its high bit where gold compares it with 2. In the state 3 the two differ, and no run gets there. A fact $J$ names a group of flops and lists the values that they hold together, where a value can leave a bit open.

**On the netlist, not on gold.** A fact is about the flops of the netlist, and the check reads a fact about gold bits through the register map. Then it is a statement about the runs of the netlist alone. These have two values and no choice in them, so nothing in a fact depends on an undefined bit, on the start that gold takes or on a chosen value. A fact about gold bits would need all three in its argument. What is lost: a gold bit without an entry has no fact.

**The rule.** The list of the certificate is a claim and no assumption. The checker makes three things of it:

1. **A step keeps it.** $J(\mathrm{next}(n,i))$ is a point, for every fact that a point reads.
2. **It holds after the reset phase.** The facts are in the set $H$ of [The base](#the-base). A fact is in $H$ at the start only when the initial values of its flops show it, because nothing chooses the start of a flop.
3. **A claim may assume it.** A claim that nothing proves for every state is made again with $\ell(n)$ in place of $n$. $\ell$ gives a group its own bits where they are one of its values, and the first value of the list elsewhere. So it stays a claim about all values of free variables, the steps of its proof need no new rule, and $\ell(n) = n$ in each state in which the facts hold. Nothing rests on what $\ell$ gives in the others.

**Why it is sound.** Let $I$ be the states of the netlist in which all entries of flops and all facts that some point reads hold. Each proved point holds for every state of $I$: a claim for every state does, and one with $\ell$ does because $\ell(n) = n$ there. The points of the flops and of the facts say that a step from $I$ ends in $I$. All of them are proved from the same $I$ and none from the result of another one, so facts that support each other need no order: this is one induction over the steps, with the conjunction as its invariant. The base says that the state after the reset phase is in $I$. A false fact fails its own point or the base, and the certificate is refused.

What has to fit together:

| Part | Rule | Without it |
|---|---|---|
| Entry of a flop | A fact names no flop with an entry. | The points read the entry in place of such a flop, and the reset phase reads the flop itself. |
| Reading a fact | A point reads the fact of a flop also through a gold bit or a flop with an entry that names this flop. | The point of the fact would be missing, or the phase would use a claim before its fact holds. |
| Reset phase | A point that is proved with $\ell$ is asked again on the unrolled logic in each step before which a fact that it reads does not hold. This logic has the flops themselves and assumes no fact. | A register could load an illegal value in the first reset step and keep it. |
| Cell inputs | They are compared in every step of the phase, so the same holds for them. | The outputs of a cell would not be one value for both sides. |
| Chosen values | A value $c_k$ is a function of $n$, never of $\ell(n)$, in the claims as in the phase. | An undefined bit would have two values where the fact does not hold. A point that reads a flop only through a value would rest on a fact whose point nobody makes. |
| Circles | The netlist reads no undefined bit that has a value, so no point of a fact rests on one. | A value could make the fact true that it needs. |
| Undefined bits, paired starts | They do not occur in a fact. For a start of the netlist outside the values gold starts at what the entry says, as always, and the phase has to bring the flops to one of them. | |
| Enables, clock gates, asynchronous resets | They are a part of $\mathrm{next}$. A fact is about the stored value, so the reset value has to be in the list. | |
| Parts of a proof | A bit counts as proved only with the points of all facts that its points read, directly or through other ones. | A proved output could rest on a false fact. |
| Two facts on one flop | Refused by the checker. The search joins such facts to one. | $\ell$ would have two values for the flop. |

A point rests on every fact that it reads, also when it is proved for every state. So a fact is in the certificate only when a claim that is proved for the states of the facts reads it.

**Where the facts come from** (`cones/facts.rs`). The RTL mapping reads them off the source ([RTL mapping](/design/equivalence-check/rtl-mapping/#facts-for-the-search)): the values of an enum type, of an enum port for the registers that feed it, and the labels of a `unique` or `priority` case. Facts are the last means. When a point fails for some state, only a fact can help, so the search asks for facts at once. When points are only open, it tries more effort and chosen values first, and asks for facts for what is still open then. It takes the facts that such points read, directly or through the logic of another fact. It asks all of them together for a step and takes the false ones out, again and again until a step keeps the rest, at most 32 times. What the reset phase does not show is taken out too, and after 8 tries there is no fact. A bit that the map makes a constant only leaves the values that have it. At most 65,536 facts are read, and a joined fact has at most 256 values.

The checker asks for chosen values in the states of the facts. So when facts come after chosen values, each point that reads a fact and has its proof in the question with chosen values is proved again, and the other ones keep their proof. The certificate has both proofs, and the checker repeats both. When this proves no more points than before, the facts are left out. `equiv/points.tsv` has a row for each fact that is used, and `stats.json` counts the facts and the points that rest on them.

The entries that the samples guess are asked without facts. So a right entry that only a fact proves can be lost when neither a name nor the record gives it.

## Why the claims prove the netlist

Values are ordered by $a \sqsubseteq b$: each bit of $a$ is x or equals that bit of $b$.

- **Operators are monotone.** For each operator of the model but `TwoState`, $a \sqsubseteq b$ gives $\mathrm{op}(a) \sqsubseteq \mathrm{op}(b)$. A defined result of a bitwise operator, a reduction, a logical operator or a comparison is fixed by bits that are defined; arithmetic and shifts by an x amount give x; an x condition merges its arms, and a more defined condition only removes arms; more defined enables only remove drivers.
- **Registers are monotone.** The next value and the visible output are chains of the same merges in the data, the enable, the resets and the clock gates.
- **One step.** Take a state of gold with the x rail in its registers, in which every bit is x or what $M$ says, and assume that the points hold. By the two lemmas, what is defined from that state is defined from $s = M(n)$ with the same value, and the point says that it equals the netlist. So no output and no cell input differs where gold is defined, and the next state has the same property.
- **Flops with an entry, and facts.** The points assume that $n$ is a state in which each entry of a flop and each fact holds, and the points of the flops and facts say that the next state is one. The base says that the state after the reset phase is one.

**Theorem.** If all points and the base hold, no run from reset reaches a difference of the miter, which keeps the x rail in the registers. In the reset phase the induction goes over the steps with the set $H$, and after it every step repeats the last lemma.

Seen from the side of gold: gold has a run with equal outputs when it may choose the value of an undefined bit at each point, which needs no monotone operators.

| Assumption | Where it is ensured |
|---|---|
| Every register bit that a cone reads has its point, and every flop with an entry and every fact | the checker collects the points itself |
| The points use the encoder of the miter | `step::one_step` and `miter::build` share `miter::sides` |
| Free values of the netlist stand for each value | the two-valued encoding makes them inputs |
| Cells that are not modelled pair one to one, with the same clock edges | `pair_cells`, `EQV0344`, `EQV0365`, `EQV0366`, and a claim about the enable of a gated clock pin |
| A clock that is read as a value has the level of the step | the trace (`clock_gate.rs`) finds each reader but wiring, inverters, gates, registers, clock pins and output ports, and gives the clocks that it reads their level. The other bits of a clock in a vector that is encoded are free inputs of one design alone, so a claim that did read one would fail |
| With several clocks the next value of each register reads the event of its own clock only, and no compared bit reads one | `step.claims` lists the events and the event of each latch, and the checker looks at the graph (`check_clocks`) |
| The resets are active in the phase, and nothing else is held | the base puts their level in at the input itself, not by its name: a free value can have the name of a port |

Exceptions, each handled before a claim is made:

- `TwoState` reads an x as 0, so it is not monotone. The RTL mapping makes it only for `?:` over unpacked aggregates, where an x matches an x. The check maps gold with the plain merge (`Rules::with_plain_aggregates`), which is defined with the same value wherever the rule of the aggregates is. Any other `TwoState` in gold is refused (`EQV0320`).
- `Free` in gold is refused (`EQV0320`). The RTL mapping makes none.

The converse is false: the claims are stricter than the miter ([Limits](#limits)). In these cases the bit is undecided, never `different`.

## Verdict

A bit is proved when its point holds and nothing that it rests on is open: one walk takes out the points that read a register bit whose point is open, theirs in turn, and those that read the outputs of a cell with an open input. The status is `equivalent` only when every compared bit is proved.

A claim that fails shows a state that may be out of reach. So a difference is never reported from a claim: a search looks for a run from reset ([The search for a difference](#the-search-for-a-difference)), and only its replay on the miter makes a bit `different`. Without one the bit stays undecided. `EQV0033` then names first the open claims that read no other register bit whose claim is open, and `EQV0038` describes one mismatch: the bit by its name in the RTL and what stands for it in the netlist, its two values, the values of the registers and inputs that show it, and whether a run from reset made a register bit wrong or the state may be out of reach. When no claim fails it names one that used its budget. `equiv/points.tsv` has every claim with its entry, its status and, for the first failures, the variables at 1.

The run reads its inputs again for the replay and for the report. Files with other content then are refused (`EQV0037`).

## Bits that gold defines

A claim says nothing about a bit where gold is undefined. So a bit counts as compared only with evidence from reset (`cones/cover.rs`, `cones/vacuous.rs`):

| Result | Evidence |
|---|---|
| covered | a run from reset that defines the bit in a compared step, replayed on `cover/cover.aig` |
| unreachable (the bit is `vacuous`) | a proof by `sc-prove` that no state that the proved entries of the map allow defines it |
| open (the bit is undecided) | neither |

The runs use the cover model, gold with the x rail in its registers. A register that stores an x holds an x there, which the graph of one step does not show. The starts are those of [The base](#the-base).

1. **Samples.** `equiv.sim_rounds` rounds of 64 random runs from reset, 64 steps after the reset phase, with the resets inactive after it. They give the x rate of the verdict.
2. **Replay.** A greedy choice takes the run that defines the most bits that have none yet, until each bit that some run defines has one, with at most 128 runs. The witness of a run names its bits (`cover/run<k>.witness`). The reader and the evaluation that check a counterexample replay it. A run that does not show every bit that it names shows none, and is an internal error (`EQV0007`).
3. **Proof of never.** It is asked only about bits that no run defines. The bits of registers that store an x in every step are encoded as x, once for each step before the first compared one, and `sc-prove` decides whether a state of the map defines the bit. Only the entries of the map with a proved claim count. A cell input is compared in the reset phase too, where the map need not hold, so the proof for it uses every state of gold.
4. **Search.** For the bits that are left the bounded search looks for a run up to step `equiv.bmc_depth` within the budget `equiv.bmc_work`, with at most 8 million variables in all steps together. A larger logic takes fewer steps (`defined-search-steps` in `stats.json`). A search that ends early is reported (`EQV0021`, `EQV0022`). Its runs are replayed too.

A bit that gold defines in some state of the map but in no reachable one stays open.

The model has the plain merge of aggregates, like the claims. So a bit that only the rule of the unpacked aggregates makes x counts as compared.

## The search for a difference

`cones/hunt.rs` looks for a run from reset on the graph of the step, which is in memory already, when some claim is not proved. It mixes simulation with short questions to a solver from the states that the simulation reached [@ho00], and takes the claims that are not proved as its targets:

1. **Run.** Generations of 3,072 runs: one of 192 steps from reset, and then as many of 128 steps as fit in 2^38 evaluations of a gate for 64 runs, at most 16. The runs of a generation go on from states of the one before, as fuzzers of RTL keep the inputs that reach something new [@laeufer18]. A state is good when few of the others have the values of its registers, where a register counts once. When some states have a register bit that differs from what the map says, half of the runs go on from the best of these, so the difference is carried towards an output, and half as many generations more may follow. The search ends with the generation that shows a difference at a compared bit which nothing excuses, and after 4 generations in which no register bit has a new value.
2. **Split.** When no run shows a register bit that differs, the solver gets 64 states of these runs, 16 at a time, and looks up to 6 steps ahead for inputs that make one differ, or a compared bit. All registers are constants in such a question, so it holds the logic of the inputs only.
3. **Show.** What differs is brought closer to an output. Every register bit has a distance, the steps to a compared bit at least. From a state with a difference, random runs and then the solver look for one in a bit that is closer, again and again. A few steps are an easy question where the whole way at once is none.

Random inputs make no program. So in three of four runs the inputs have the values that gold compares with (`cones/values.rs`), and nothing about a design is built in:

- **Conditions.** A tree of ANDs over several signals of gold is a condition, such as the comparison of an opcode or the label of a `case`, with what gates it on every way to a register or an output. The 16,384 conditions with the most readers are followed back to the inputs, through multiplexers and up to 8 register steps, as test generation justifies a value [@goel81]. Each gives values of some input bits: on `ibex.minimal` whole instructions, on both halves of a fetched word, and the addresses of the control registers. Each step puts some of these sets in.
- **Codes.** A condition over parities of inputs is the check of an error code. The check bits then follow the data in three of four runs. `ibex.full` checks its instructions and its data this way, and random words nearly always end in an exception.
- **Quiet inputs.** An input bit that is in no such set is nearly always 0 in some runs and nearly always 1 in others, and a run hands this on to the runs that go on from it. An interrupt or an error at every other step would let no program go on.

Both sides run on their own registers. A gold bit that is undefined takes the value of the netlist, as in the proof above. A run that is found is no difference of the design yet, for two reasons, and both are checked outside the search:

- The step reads a stored x as one value. So the run is replayed on the miter with the x rail in the registers and the rule of the aggregates, and a defined gold bit has to differ there. The free values of the implementation go over in their order, which both encodings share; an output that is free where gold is defined is then `different`.
- A register without a reset starts at any value in gold. So the bit counts only when no start of gold keeps it equal in every step of the run ([The run in frontend mode](/design/equivalence-check/#the-run-in-frontend-mode)). Three values decide that for most runs: with every free start unknown, a bit that differs for certain differs for every start. The rest goes to the solver. The search asks the first of these questions itself, for whole words of runs, and gives the runs that nothing excuses first. For the others it also keeps runs that differ after 24 and after 96 steps, because an early difference often rests on such a start.

The runs that are kept show each bit that differs in the generation. At most 16 bits are confirmed, each with its trace on disk, and with a difference in hand long runs of a large design are not replayed for more bits; the other bits that rest on a failed claim stay undecided. Every bound counts runs, steps, gates and conflicts, and the first find in the order of the tasks wins, so the result is the same at any thread count.

## The register map

1. **Names.** Latches with one declared name in both designs, then the [register name pairs](/design/equivalence-check/search/#register-name-pairs). The first kind is for the Word IR: a flop of the source that is a module of its own, with a register of one bit, has the name of the net that it drives in the name table, as a flop of a library has, and the Word IR has it under its declared name (`cones/map.rs`). The register name pairs read the declared name too, for the flop of a netlist. A register that holds a part of an array element (one beat of a line of a cache) has the name of the bits it holds.
2. **Record.** The constants and merges of the [equivalence record](/formats/equiv-record/), when the run has one. A merge spreads the entry of one bit to the other. When both bits have a flop, the merge is an entry of one of the two flops.
3. **Simulation** (`cones/guess.rs`), for the bits that a cone reads and that have no entry. The method is the correspondence by partition refinement of [@vaneijk00]. The flops of the netlist and the open bits start in classes of equal values in samples from reset, with one class for the bits that never changed and the constant. In these samples the gold bits with an entry follow the netlist (`cones/samples.rs`): on its own registers gold takes another way after the first undefined value that reaches a control register, and then a bit agrees with no flop that stands for it. An open bit that an undefined value reached is compared with the flops only where none did; runs with other values for the undefined bits show where that is. It follows a flop that agrees in the next pass, so the bits that read it see the right value, and the passes go on until no bit changes its flop. The netlist reads no register of gold, so its flops run once and each pass evaluates the logic of the open bits only. A round takes random states in which the whole partition holds, does one step and splits the classes. A longer run from reset cannot replace this: two registers that no short run moves look like two constants. The failures of the points of the open bits refine the classes further. A flop that moves only after a rare input, such as a mode of a cryptographic core, stays in the class of the constant in all rounds, and so do the registers that this mode loads. The point of such a register fails in a state where the mode is on, which no state of the classes is. So the failed states are looked at with the values of their own too: the flops with an entry keep them, the open bits that fail and the flops without an entry have the value of their class, and the flop that has the next value of the bit in all these states is its guess. In `caliptra.core` 378 bits of a polynomial multiplier have no other way to their flops when the names do not give them; otherwise it depends on the values that the solver picks for a failure whether they are found, and all outputs rest on them.

Every entry is a guess and its point decides. A guess of the samples and an entry of a flop that fail are taken back, and what reads them is asked again.

A wrong line of the record and a wrong name are left out, and the whole check starts again without them, so the verdict and the certificate are those of a run that never had them (`cones/wrong.rs`). `EQV0039` names them. A run that proves all with the entries as they are looks for none:

1. **Gold alone.** A line of the record is a statement about register bits of gold. 1,024 runs of gold from reset in three values, where an undefined value and a free start are unknown, refute each line that is false in one of them. An error of the netlist has no part in this.
2. **Another entry.** The register bits whose claims fail first, and those without an initial value that such claims read, lose their entries when the samples contradict these, and the samples look for others. An entry that is wrong only in a step without the edge of the one clock is taken as contradicted, because the samples have the edge in every step. When more outputs are proved with these, or as many with fewer failures, the old ones were wrong: each line of the record that the new entries do not agree with goes, and the names when no line is at fault.
3. **Flops.** When all is proved after the entry of a flop was taken back, the line behind it goes too.

The check starts again at most twice for lines and twice for names.

## The effort

The repeated calls of the claims share an allowance of conflicts: that of a first call (1,000) for each claim, and for 4,096 claims at least. So the bound of these calls grows with the claims that are asked. Most claims need a small part of it, and the few hard ones get what is left. The allowance is for the repeated calls only. The reduction of the first side, the sweeps with the budget of a call, the words and the last sweep over what waits for an open pair are not taken from it: they are bounded by the size of the question alone. In the first question of `ibex.full` against its netlist they need 3.1 million conflicts, and the repeated calls 1.3 million.

The first question has all claims and gets the allowance of 4,096. What it leaves open is asked again as a question of its own: with [chosen values](#chosen-values) where gold is undefined, and then with four times the effort. A long search in the first question can be one for a question that is the wrong one. Two products whose operands are equal only where gold is defined have no inner points in common, while with chosen values they are one graph. In `caliptra.core` this is so for each claim that the first question leaves open, and an allowance for its 431,177 claims would let it search for hours. A question about facts, about the reset phase or for a bit that gold never defines has the allowance of its own claims. An entry of a flop whose claim is open after the first question is taken out of the map, so only the allowance of the first question is for it. A call has at most 1,024 times the conflicts of a first one. One claim can still use most of the allowance, because the open pairs below it are asked again with each longer call too: one bit of a product used 14.3 of 16.4 million conflicts. Once a claim fails, the netlist is not proved, and a hard claim beside it can be a wrong one that no call decides. Then the hard pairs get 8 million conflicts at most (`ibex.full` needs 1.3 million), and what is over an open pair and the open claims 256,000 each. A question for chosen values has no such bound: a claim that fails there says that the choice is wrong, and nothing about the netlist. Of the 68 output claims of `cvfpu.full` that need chosen values, one was made false in that question: with the bound 40 of the other 67 are proved (15.3 million units of work, 1,522 s of CPU), and without it all 67 (25.2 million, 2,253 s). When none is false the bound changes nothing: 68 proved with 23.7 million units both ways. A register with some bits proved and some open can be a sum whose low bits the netlist has in another register. Then its open bits are asked as a question of their own, which has gold's low bits too, and the proof engine [writes the missing sums](/design/frontend-and-synthesis/equivalence/#the-self-check) as gates of the question. Each register has its own question, because two such sums with equal low bits hide each other's rows. These questions come before the other ones that are asked again, at most 64 of them, and make no repeated calls. The checker takes the gates of a question as definitions, so it needs no rule for them. A claim that is a wide OR of products, which the netlist can group in another way, is asked [by its products](/design/frontend-and-synthesis/equivalence/#the-self-check). The gates that this adds are in the proof, and they are definitions too. In every question a hard pair is a reason to ask its register or port alone, with all of its bits that the question has: *A word alone* in [Equivalence](/design/frontend-and-synthesis/equivalence/#the-self-check). The proof engine asks the pairs that everything else waits for first ([Equivalence](/design/frontend-and-synthesis/equivalence/)).

`equiv/stats.json` has the conflicts of a run and of each question that needed any (`question-<n>-<what>-...`):

| Count | Content |
|---|---|
| `conflicts-claims` | the claims asked, each as often as it was asked |
| `conflicts-copies` | the claims among them that are [copies of others](/design/frontend-and-synthesis/equivalence/#the-self-check): they take no conflicts, and their steps are in the certificate |
| `conflicts-charged`, `conflicts-not-charged` | the conflicts taken from an allowance, and the others |
| `conflicts-spots`, `conflicts-spots-at-end` | the open pairs with no open pair below them, after the first sweeps and before the last one |
| `conflicts-words-alone` | the registers and ports that were asked alone inside a question |
| `conflicts-<step>` | the conflicts of one step: `small`, `reduce`, `sweep`, `roots` (charged), `words`, `waiting` (the last sweep), `goals`, `products` (charged), `again` (charged) |

A question is about the `claims`, the `facts`, a step without the clock edge (`at-rest`), one register or port (`word`), what is asked `again`, with `chosen` values, or the reset phase (`base`). The trials that look for entries and the search for outputs that gold never defines are not counted.

## The certificate

Three files in `equiv/cert/`:

| File | Trusted | Content |
|---|---|---|
| `step.aig` | yes | the graph of one step, AIGER 1.9 |
| `step.claims` | yes | text: which literal is which output, cell input, register bit, reset, cell output and undefined bit, with the widths and counts of the models; with several clocks also which input is which event, and the event of each latch |
| `cones.cert` | no | the register map with the entries of flops, the facts about flops, sections (a graph with named leaves, which can have gates that the search added, and a list of equalities, each with the rule that proves it) and the values of undefined bits, one graph for all |

A section is about one step from any state or about a step of the reset phase. Its leaves say which variable they are, so nothing has to agree on a numbering. The checker (`sc-equiv-cert`, `src/cones/`) uses no code of the search:

1. **Claims.** It makes the points and their graph from the first two files and the map. The list of literals has to have every output bit, cell input bit and register bit that the models count. An entry may name no flop that has an entry itself, so a flop is read through one entry at most, and a fact names no flop with an entry and no flop of another fact.
2. **Steps.** It checks each equality of a section under the assumption that those before it hold, so by induction over the list all of them hold. The classes keep the number of the step that merged them, so the state before any step can be read at any time and the steps are checked in parallel.
3. **Meeting.** It reads the graph of the claims into the classes of the section, gate by gate by kind and operands. A claim is proved when its two sides land in one class. A claim that the search forgot, or proved for another map, does not. The claims that are left are made again for the states of the facts, and then with the chosen values put in too, and meet the sections that are about those.
4. **Reset phase.** It unrolls the phase itself by the rules of [The base](#the-base). What one step does not decide needs a section for that step, or for that question of the phase without an order ([Several clocks](#several-clocks)).

| Rule of a step | What the checker does |
|---|---|
| structure | compares kind and operands with the gate that the step names, or applies an identity of one gate |
| truth table | evaluates the listed gates over at most 6 points; a table that does not close goes to the solver |
| parity | adds the listed equations over GF(2); the solver proves that the rest is 0 |
| word | expands the difference of the two words modulo $2^w$ to 0 with the listed adders; the solver proves each adder |
| solver | CaDiCaL, with the proof checked by [sc-lrat](/design/equivalence-check/lrat/) |

**Many steps in one CNF.** One solver process for each step would not scale. The steps of a list rest on each other, so one CNF asks for the first of up to 64 steps that fails: $d_i$ means that step $i$ fails and everything before it holds, and the clause is $d_1 \lor d_2 \lor \dots$ If some step is wrong for some values of the leaves, take such values and the first step that fails for them. The clauses use gates and the classes before the first step of the CNF only, so these values satisfy it. A CNF without a solution proves all its steps. The adders of a word are asked the same way, 128 at a time, first with their inputs as free variables. A step that fails there is asked alone with all of its logic.

**What stays trusted.** The readers and the encoder up to the first two files, the checker, [sc-lrat](/design/equivalence-check/lrat/) with what its proof trusts, and the argument above. A run that defines a bit rests on the encoder of the cover model, on the starts that the check puts into it from the register map (`cover.rs`), the reader and the evaluation of a trace. With a wrong start there a bit could count as compared that is undefined in every run that the proof is about. The proof that gold never defines a bit has no certificate; a fault there can call a bit `vacuous`, never `equivalent`.

**certifaiger as the oracle.** For a reset phase of one step the register map is an inductive invariant of the miter from reset: after the first step a gold register bit is x or has the value of its entry. That is a witness for certifaiger, on a model that has the x rail in the registers, so it looks at the whole argument and not at the claims alone. `tests/it/cones_oracle.rs` makes it for random modules; `agree.rs` of `sc-equiv-cert` runs certifaiger on some of them. In a longer phase a register can differ from its entry in between, and what it holds then is no function of the state. It is an oracle for small designs: one property over all registers and no proof steps do not scale.

## Evidence

Our measurement: the netlist check on netlists of our own synthesis (sky130) with its record, 16 threads, CaDiCaL 3.0.1 and lrat-trim 0.2.1. The host has 20 cores and 28 threads and had a load of 50 to 63 from other jobs, so the wall and CPU times are upper bounds. `ibex.full` ran at a load of 22 to 48, and `cvfpu.full` with 6 threads at a load of 5 to 8. Efficiency is CPU over wall time times threads.

| Design | Claims | Open | Outputs proved | Wall | CPU | Peak memory | Efficiency |
|---|---|---|---|---|---|---|---|
| `ibex.minimal` | 2,401 | 0 | 394 of 394 | 6.6 s | 36 s | 437 MiB | 0.34 |
| `cv32e40p.default` | 2,644 | 0 | 232 of 232 | 7.6 s | 44 s | 519 MiB | 0.36 |
| `cva6.default` | 39,470 | 0 | 10,499 of 10,499 | 170 s | 1,470 s | 3,206 MiB | 0.54 |
| `ibex.full` | 63,937 | 0 | 394 of 394 | 163 s | 1,209 s | 2,659 MiB | 0.46 |
| `cvfpu.full` | 7,039 | 0 | 73 of 73 | 601 s | 2,574 s | 2,490 MiB | 0.71 |

The checker alone, at a load of 12 to 23:

| Design | Steps | Steps for the solver | Solver calls | Wall | CPU | Its own CPU | Peak memory |
|---|---|---|---|---|---|---|---|
| `ibex.minimal` | 81,346 | 9,593 | 151 | 2.4 s | 25 s | 0.7 s | 64 MiB |
| `cv32e40p.default` | 83,566 | 9,204 | 144 | 2.2 s | 26 s | 0.7 s | 75 MiB |
| `cva6.default` | 744,565 | 123,039 | 2,253 | 71 s | 930 s | 14 s | 550 MiB |

On `cva6.default` the check takes more than half of the CPU time of the run. Nearly all of it is CaDiCaL. 5 % of the calls take about half of the time: 64 steps over 60,000 to 90,000 variables. Smaller lists (16 or 32 steps in a CNF), logic cut near the step, and other options of CaDiCaL made it no faster. On 8 threads the check of `cva6.default` takes 651 s of CPU and 101 s: with 16 the solvers share cores.

- **The base.** The reset phase asks only the claims that read a register for which the map does not hold yet, or that no step proves. On none of the designs here does one of them reach the proof engine, in both commands: folding decides the few that there are, 33 on `cva6.default` and 3 on `ibex.full` against the netlist.
- **`cvfpu.full`** has multiply-adds and sums of products whose adders are not those of the source. 164 of its claims rest on chosen values: 68 output bits and 96 register bits. The others hold for free values. The certificate has 1,731,006 steps and 194 words with 606,596 adders. What it needs, on the question of all 164 claims with chosen values (6 threads, 16,384,000 conflicts for repeated calls):

  | Without | Open claims | Work | Time | CPU |
  |---|---|---|---|---|
  | nothing | 0 | 12.5 million | 87 s | 307 s |
  | the carries inside a word | 163 | 31.2 million | 376 s | 1,581 s |
  | the adders that the difference of two words names | 0 | 12.0 million | 80 s | 299 s |
  | three quarters of the conflicts for repeated calls | 0 | 12.5 million | 87 s | 306 s |
  | chosen values (all undefined bits free, the whole run) | 164 | | | |

  Asking open pairs over the nearest gates only, on their own logic apart from the rest, or with more conflicts for the ones that others wait for made it no faster, so none of it is there.
- **The search for the values** takes 10 simulations on `cvfpu.full` for the rounds of its 841 places on three levels, 0.9 s of the run with 6 threads, and no change was undone. The first round changes 63 of the 70 places that want it. The claims hold for other random patterns too: 73 of 73 outputs with `equiv.seed` 1, 2 and 5 and with all variables numbered 2 and 3 higher, 592 s to 650 s, and no place wants another value at the end. When all places of a round change at once, for four rounds, chance decides. The question is then 69 output claims with chosen values, which the solver has 16,384,000 conflicts for:

  | Patterns | A round changes places that do not meet: claims proved | Work | A round changes all: claims proved | Work |
  |---|---|---|---|---|
  | seed 1 | 69 | 12.4 million | 69 | 25.3 million |
  | seed 2 | 69 | 13.1 million | 10 | 32.5 million |
  | seed 3 | 69 | 13.0 million | 69 | 25.9 million |
  | seed 4 | 69 | 12.9 million | 69 | 12.9 million |
  | seed 5 | 69 | 14.9 million | 42 | 34.0 million |
  | numbers 1 higher | 69 | 13.5 million | 69 | 23.0 million |
  | numbers 2 higher | 69 | 12.4 million | 18 | 32.6 million |
  | numbers 4 higher | 69 | 13.3 million | 69 | 22.5 million |

  With 69 claims proved and twice the work one of four products has a wrong bit, and the solver proves what is above it alone. Four other orders of the gates of the graph leave the values as they are but for three places, and all claims are proved with them.
- **`ibex.full`** (two cores in lockstep, memories in flops, 63,428 flops) has 63,937 claims, and none rests on a chosen value. The hard ones are bits 31 to 33 of the sum of products of the single-cycle multiplier in both cores: the netlist uses that the product never leaves a part of its 34 bits, so carries of the netlist are other bits or products there. The proof has no rule for a range; how the [search for adders](/design/frontend-and-synthesis/equivalence/#the-self-check) gets there is on the page of the engine. All repeated calls use 600,000 of the 64 million conflicts that the claims allow. The search takes 112 s and 793 s of CPU, and the check 28 s and 374 s of CPU: it repeats all 1,983,012 steps, 159,847 of them with 2,718 solver calls, and 10 words with 4,509 adders. The claims and the certificate are the same at 4 and 16 threads.
- **Undefined bits.** The gates are those of the step, without the runs for the cover. The bits and gates for [arithmetic](#arithmetic-on-an-undefined-word) are few, and the work of the proof engine is at most 7 % more than that of a check without them (6 threads):

  | Design | Check | Undefined bits | Of arithmetic | Gates of the step | Added by arithmetic | Work of the proof engine | Without arithmetic |
  |---|---|---|---|---|---|---|---|
  | `ibex.minimal` | netlist | 825 | 66 | 194,034 | 0.14 % | 94,005 | 94,453 |
  | `ibex.minimal` | frontend | 826 | 66 | 213,485 | 0.12 % | 104,548 | 103,960 |
  | `cv32e40p.default` | netlist | 568 | 32 | 265,635 | 0.05 % | 87,269 | 87,269 |
  | `cv32e40p.default` | frontend | 629 | 32 | 304,200 | 0.04 % | 157,487 | 155,954 |
  | `cva6.default` | netlist | 15,690 | 335 | 7,860,396 | 0.14 % | 3,368,766 | 3,447,732 |
  | `cva6.default` | frontend | 26,560 | 294 | 10,506,972 | 0.10 % | 2,946,336 | 3,008,772 |
  | `ibex.full` | netlist | 3,149 | 732 | 3,812,904 | 0.08 % | 4,272,306 | 4,024,432 |
  | `ibex.full` | frontend | 3,150 | 732 | 3,985,372 | 0.07 % | 40,375,297 | 39,791,251 |
  | `cvfpu.full` | netlist | 59,510 | 9,740 | 2,609,948 | 1.5 % | 29,601,585 | 31,366,513 |
  | `cvfpu.full` | frontend | 66,946 | 7,540 | 3,131,516 | 1.0 % | 12,560,038 | open |

  `cvfpu.full` has claims on chosen values, and so has `ibex.full` against the Word IR, for claims that the [first question](#the-effort) leaves open. For the others the search for values does not run. The CPU time of the whole frontend check of `cva6.default` is 10 % to 11 % more in two pairs of runs, one after the other (1,411 s against 1,558 s, and 1,969 s against 2,193 s). All of it is time of CaDiCaL in the checker, for 0.3 % fewer calls. That time moves both ways: it is 9 % less for `ibex.full` and 28 % less for `cvfpu.full` against the netlist (runs at different loads).
- **Memories and decoders.** Three frontend checks, 6 threads, at loads of 18 to 320, so the times are upper bounds:

  | Design | Claims | On chosen values | Outputs proved | Wall | CPU | Peak memory |
  |---|---|---|---|---|---|---|
  | `taxi.kc705_gmii` | 875,378 | 0 | 53 of 53 | 2,169 s | 7,048 s | 10,315 MiB |
  | `snitch_cluster.minimal` | 226,756 | 9,880 | 6,096 of 6,096 | 2,087 s | 7,279 s | 4,225 MiB |
  | `blackparrot.unicore` | 23,592 | 655 | 10,272 of 10,272 | 955 s | 3,037 s | 1,482 MiB |

  Each needs one thing of its own. `taxi.kc705_gmii` has buffers of 16,384 words in flops: [a read is a tree](/design/equivalence-check/rtl-arrays/#cost) on both sides, and the claims about the words are [asked by themselves](/design/frontend-and-synthesis/equivalence/#the-self-check). `blackparrot.unicore` has [undefined bits beside a memory](#free-values-of-the-word-ir): without the cut signals 650 claims stay open, 95 of them, about one port, after 4.4 million units of work, and with them these 95 take 18,010. `snitch_cluster.minimal` has a decoder behind a cache: on random patterns alone 1,094 claims stay open. Most of the CPU time of the last two goes to the first question, which asks these claims for free values.
- **Without the record** the first three designs are proved too, with entries from the samples (44, 284 and 5,600 bits), and `cvfpu.full` too: 73 of 73 outputs in 1,255 s and 5,720 s of CPU. It has 1,890 open bits, and in the samples 1,777 agree with the flop that the record names and 113 need no entry. When gold runs on its own registers in the samples, some 700 of them find no flop.
- **Seeded errors.** Netlists with one error each. None is `equivalent`, and every `different` has a replayed trace from reset (12 threads). The steps are those of the shortest trace:

  | Error | `ibex.minimal` | `cv32e40p.default` | `cva6.default` |
  |---|---|---|---|
  | a NAND is a NOR | different, 201 steps | different, 8 steps | undecided |
  | an inverter is a buffer | different, 3 steps | different, 19 steps | different, 2 steps |
  | an and-or gate is an or-and gate | different, 813 steps | different, 17 steps | different, 267 steps |
  | a reset flop is set | different, 58 steps | different, 8 steps | undecided |

  | Error in `ibex.full` | Result |
  |---|---|
  | a NAND is a NOR in the multiplier | different, 273 steps |
  | an adder in the middle of the multiplier has its outputs swapped | different, 455 steps |
  | an adder at the top of the multiplier has no carry in | undecided |
  | a NAND is a NOR in the shadow core (an event counter) | undecided |
  | a NAND is a NOR in the load-store unit | undecided |
  | two flops of a cache memory have swapped data | undecided |

  What the runs reach decides this. The error of `ibex.minimal` in the divider needs a legal divide with operands in registers and shows after some 800 steps. `cva6.default` clears its caches for more than 250 steps after the reset, so the runs need generations to reach an instruction at all, and the two errors that are left are in the floating point unit and its registers, which a program has to turn on first. `ibex.full` checks a code on every fetched word. Its shadow core has a wrong counter bit after 838 steps, which no output shows, and the message says so.
- **Threads.** The verdict, `points.tsv`, the certificate, the log of the checker and the runs from reset are the same at 1 and 16 threads on `ibex.minimal` and `cv32e40p.default`; the verdict, `points.tsv` and the certificate of `cvfpu.full` at 8 and 16.
- **Random modules** (`tests/it/cones_random.rs`): small modules of gold with every operator that is allowed, cells that are not modelled, clock gates, resets of both kinds and levels and drivers of a net, against netlists that are right or wrong, and with wrong entries of the map. The miter is decided by enumeration of its reachable states. In half of them no claim counts as proved for free values, so it has to rest on chosen ones: those of the simulation, or random functions of the netlist and the inputs. An odd seed builds gold with all columns of a sum, as `equiv.netlist` does, and an even one with those that are read, as `equiv.frontend` does. The encoder makes the exact answer too, so it would share an error in a sum. For this the exact answers of the two settings are compared where their logic differs. 20,004 seeds. In 16,251 decided modules, 8,140 with all columns and 8,111 with those that are read, the two exact answers agree in all 2,978 with other logic, no proved bit has a reachable difference and no bit called never defined is defined, and the checker accepts every certificate of the check. 1,344 of them have a proved claim on a chosen value, 40 one of the reset phase, 335 a cell beside it, 309 a reachable difference and 118 a proved claim about a flop (78 of these with claims in the reset phase). In 3,541 the map chose a constant start for gold, and in 582 of these another start of gold shows a difference at a proved bit. In 528 the netlist has a copy of a flop with an entry, and all bits are proved. In 3,162 the search took two flops for equal, or one for a constant, and did not make the claim: in 949 of them it proved all bits and the checker refused, and each one that the checker accepts is right. 26,484 certificates got one to three random errors and were checked for all bits: 24,502 are refused, and none of the others is about a module with a reachable difference (an error can be harmless, like a step that nothing needs). In 2,163 the choices differ, by a value for a real input or a second value for a bit, for example. In 495 a value reads a flop with an entry, and all of these are refused. Each bit that counts as compared has a reachable state that defines it, and no proved bit with such a state stays open. In 3.0 % of the modules a proved bit that no reachable state defines stays open, because no proof was found. The test shares the x rules of the encoder with the check, so it says nothing about those; [Semantics](/design/equivalence-check/semantics/#mutation-controls) has their tests.
- **Random modules with the inputs for arithmetic**: another range of the same test, 96,000 seeds. In 78,054 decided modules no proved bit has a reachable difference and the checker accepts every certificate of the check. 6,789 of them have a proved claim on a chosen value, 1,433 of these beside a reachable difference. Of 126,642 certificates with random errors none that is accepted is about a module with a reachable difference. 12,000 seeds of the [test with facts](#facts-about-flops) hold too.
- **Random differences** (the same test): each run of the search is replayed on the miter. 70,840 of 92,287 runs show a difference there, all of them at a bit that a reachable state shows too. In 1,018 of the 7,892 modules with a reachable difference some bit that differs has no run.
- **Random records** (`a_random_record_proves_no_wrong_bit_and_costs_no_right_one`): 8,039 modules with one to four random lines, most of them wrong. No proved bit has a reachable difference. In 5,356 a line is left out, and the certificate is that of a run without these lines in all but 38, where one more line or name is left out. 46 modules lose a proof that they have without the record: lines that contradict each other, about registers without a reset.
- **Random proofs** (`cones_fuzz.rs` of `sc-equiv-cert`): 250,000 lists of random steps of all rules against the truth tables of their nodes. No list with a false step is accepted.
- **Bits that gold defines.** On `ibex.minimal`, `cv32e40p.default`, `cva6.default` and `cvfpu.full` one replayed run defines every compared bit (394, 232, 10,499 and 73), so nothing is left for the proof or the search and no bit is open. The same holds for `ibex.full` (394), `cvfpu.fp32_fma` (44) and `spi_host.default` (52). The cover model and its runs take 15 s of the 170 s and 0.4 GB of the peak memory on `cva6.default`: the same check without them, measured just before, takes 155 s, 1,445 s of CPU and 2,800 MiB. The encoding of the model is serial and takes most of the time.
- **Flops that are equal.** On `ibex.full` synthesis proves that the two bits of the round-robin way of the instruction cache are complements, keeps both flops and reads `!q[0]` for `q[1]` in four registers of the main core. Without the entry of a flop these four claims fail in states that no run reaches, and with it, from the merge of the record, they hold. It is the only such entry there, and the three designs that are proved need none. A copy that the record does not relate is not found. The count `netlist-without-partner` of `stats.json` is the number of flops of the netlist that a claim reads and that no entry names. It is 0 on all designs of the table with their record.
- **Facts.** No design of the table asks for a fact: the claims hold for every state, on `cvfpu.full` some of them with chosen values. So the work of the proof engine and the number of steps are those of a run without the facts. What it costs when a design needs both, with the facts after the chosen values: a run of `cvfpu.full` that is made to ask for facts at the end proves all of its 164 claims on chosen values again, because each reads one of the 8 facts. It takes 14,520 s of CPU in place of 6,289 s, 3,160 s in place of 943 s (at a load of up to 100), and 3,132,617 steps. This is the worst case, in which every such claim reads a fact. Four small netlists show the kinds: a state register whose high bit stands for its last value and an array of enum registers are proved with one fact each, a table read by an enum port needs none, because gold is undefined for the other values, and a state that is loaded from an input has a false fact, which is dropped.
- **Random modules with facts** (`cones_random.rs`): 20,004 seeds. Gold has a state register with two or three of its four values, the netlist has other values in the states that no run has, and a part of the facts is wrong. In 16,284 decided modules (8,170 with all columns of a sum, 8,114 with those that are read) no proved bit has a reachable difference and the checker accepts every certificate of the check. In 2,145 all bits are proved with a claim on a fact, and 2,130 of these are not proved without the facts. 2,116 of the 2,145 have questions in the reset phase, 353 a claim about the entry of a flop, 494 one on a chosen value, 59 both, 568 a cell. 516 more have an open bit beside a claim on a fact, and 326 a reachable difference. In 5,502 the search drops a fact. In 4,704 it takes every fact for true and says nothing: in 1,501 of them it proves all bits and the checker refuses. 8,414 certificates have an error in the facts, 71 of them are accepted, and all that are accepted are right by the exact answer. In 4,207 modules without a reachable difference some bit stays open.
- **Oracle** (`tests/it/cones_oracle.rs`): the register maps of 866 accepted certificates are inductive invariants of the miter for the split checker, and certifaiger agrees on 6 right and 6 wrong ones. For certificates with facts the invariant has the facts too: 203 of them are inductive, and 191 are not without the facts.
- **Several clocks, random modules** (`tests/it/cones_clocks.rs`): the modules of the random test with each register on an edge of one of two clock ports, against netlists with clock gates of their own and seeded errors, 50,004 seeds. The exact answer is made without the encoding of several clocks: each event is a clock gate of a model with one clock, and all sets of events are enumerated in all reachable states, with the counts of the reset phase and the levels of the ports. In 34,804 decided modules (17,387 with all columns of a sum, 17,417 with those that are read), 22,757 of them with several events (17,238 on both ports, 8,709 with both edges of a port, 3,190 with three events, 5,537 with a clock pin of a cell), the miter and the cover model give the exact answer for every bit, no proved bit has a reachable difference and the checker accepts every certificate of the check. A reachable difference has 2,565 of 4,742 netlists with a register on the other clock, 1,718 of 3,193 on the other edge, 533 of 990 with a gate on the other clock, 1,041 of 1,859 with a pair of two clocks in one flop and 1,688 of 3,087 without an asynchronous reset. 256 with a clock pin on the other port are refused. Of 11,716 modules with several events and no difference 6,084 are proved in all bits, 1,012 of them with a register that waits for an edge in the reset phase and 80 on a fact; the others have an open bit. 57,693 certificates got random errors: 54,186 are refused, and none of the others is about a module with a reachable difference.
- **The rule of the reset phase** (`tests/it/cones_clocks.rs` of `sc-equiv-cert`): 4,000 small random systems of members on two clocks against all orders of the edges. No member that the rule calls right is wrong after any order. Of 6,159 members that are right 136 stay open, and all 5,129 that are wrong are open.
- **Several clocks, designs.** `cdc_fifo_gray` of the PULP common cells (two clocks, a reset for each, gray pointers through two flops) through our synthesis (sky130), with the clocks from its constraints, 28 threads:

  | Words x bits | Register bits | Claims | Check | Verdict | CPU | Peak memory |
  |---|---|---|---|---|---|---|
  | 8 x 8 | 106 | 116 | frontend | 10 of 10 proved | 0.0 s | 252 MiB |
  | 8 x 8 | 106 | 116 | netlist | 10 of 10 proved | 0.3 s | 310 MiB |
  | 32 x 32 | 1,126 | 1,160 | frontend | 34 of 34 proved | 0.8 s | 312 MiB |
  | 32 x 32 | 1,126 | 1,160 | netlist | 34 of 34 proved | 1.8 s | 373 MiB |
  | 128 x 64 | 8,370 | 8,436 | frontend | 66 of 66 proved | 10.0 s | 691 MiB |
  | 128 x 64 | 8,370 | 8,436 | netlist | 66 of 66 proved | 14.9 s | 737 MiB |

  Seven netlists of the smallest one with one error each are all `different`, with traces of 13 to 99 steps: a flop of a synchroniser (the first, the second) or a gray pointer on the other clock, a clock gate on the other clock, both clocks swapped, a flop on the falling edge, and a flop with the reset of the other domain.
- **One clock with an asynchronous reset, designs.** Each of the five has asynchronous resets, so each claim about a register has two halves. The work of the proof engine is exactly that of a check in which every step has the edge, and the checker replays more steps on `cvfpu.full` only. 6 threads:

  | Design | Outputs proved | Work of the proof engine | Added steps of the certificate | Added gates of the step | CPU | Peak memory |
  |---|---|---|---|---|---|---|
  | `ibex.minimal` | 394 | 94,453 | 0 of 81,451 | 6.1 % | 14 s | 425 MiB |
  | `cv32e40p.default` | 232 | 87,407 | 0 of 83,566 | 8.0 % | 17 s | 481 MiB |
  | `cva6.default` | 10,499 | 3,335,674 | 0 of 744,619 | 2.5 % | 581 s | 3,166 MiB |
  | `ibex.full` | 394 | 4,035,734 | 0 of 1,985,178 | 11.6 % | 679 s | 2,222 MiB |
  | `cvfpu.full` | 73 | 41,414,631 | 5,041 of 2,033,107 | 1.6 % | 4,679 s | 2,727 MiB |

- **One clock with an asynchronous reset, random modules**: 818 decided modules of the random test, 245 of them with an asynchronous reset, against a check in which every step has the edge. The answer is the same for all 573 others. In the 245, 13 bits that the other check proves have a reachable difference by a pulse of the reset between two edges. 25 more bits, in 13 modules, stay open without a reachable difference at an output. The reachable states of a miter with each register as an output show why: in 8 of these modules a register of the netlist has a wrong value that no output shows, and 5 netlists are right. 4 of these keep a register at its reset value in a flop without the reset (see [Limits](#limits)), and the fifth is proved when free values of the undefined bits count too, which the test forbids there. The same comparison on 1,640 modules with facts, 708 of them with an asynchronous reset: 139 lose a proof, 59 of them with a reachable difference at an output and 66 with a register of a wrong value that no output shows. In 14 the netlist is right: 13 are the case in Limits, and one is again proved when free values count.
- **Gated clocks and clocks that are read as data, random modules** (`tests/it/cones_micro.rs`): modules with two clock ports, up to two gates in a chain with inverters between them, registers on both edges of each clock and logic that reads clocks, against netlists with seeded errors. The reference is a simulation of the nets at each edge, written apart from the encoder. It goes through every state, input and set of ports that change at one moment, with both levels for a reader at the edge. In 3,063 decided modules no logic reads a gated clock, and in 6,836 some may. No proved bit has a run that differs, and each bit that a run shows to be different has a run that no run of gold agrees with. Of the first kind 2,114 modules have no difference, and 1,738 of them are proved in all bits. The simulation finds a wrong proof with the enable of now at the closing edge, with a latch that shows what it holds only, and with one that shows its next value only. It finds a wrong difference with one reading of a clock at its edge in place of both.
- **Made clocks, random modules** (the same test): modules with two clock ports and one or two made clocks, which are dividers, choices between two clocks with a register or an input as the selector, gates without a latch and random logic, some with a gate or an inverter behind them. The netlists have the choices swapped or the other phase, the registers of a made clock on another one, an enable on the first clock in its place, a copy or the inverse of it, and a register in place of its logic. The simulation gives a made clock its edges when its logic settles, and runs the processes on it before and after the other registers of the moment have their values. In 2,784 decided modules of 3,000 no proved bit has a run that differs, and each bit that a run shows to be different has a run that no run of gold agrees with, in any order. 1,451 of them have made clocks in both designs that are one. 2,204 have no difference, and 2,033 of these are proved in all bits. The refused ones have a data input as a clock or an enable that reads the clock of its gate. The simulation and the designs in `tests/it/made_clocks.rs` find a wrong answer without each rule of [Made clocks](#made-clocks): without the claim about the value, without the one that gold defines the clock, without the comparison of the ports, with shared events and no pair, with events in the replay that no clock gives, and with one order of them.
- **Designs with made clocks** (6 threads). `serial_link.default` sends its data on a clock that a register divides by a number that the registers of the design hold. `cheshire.default` has the same block, and its test port `test_mode_i` is held at 0. All outputs are proved. The machine had other jobs, with a load of 47 to 48.

  | Design | Against | Register bits | Claims | Outputs proved | Wall | CPU | Peak memory |
  |---|---|---|---|---|---|---|---|
  | `serial_link.default` | the Word IR | 2,490 | 2,623 | 350 of 350 | 2 s | 3 s | 197 MiB |
  | `serial_link.default` | a Sky130 netlist | 2,490 | 2,623 | 350 of 350 | 3 s | 4 s | 203 MiB |
  | `cheshire.default` | the Word IR | 129,998 | 121,338 | 816 of 816 | 831 s | 2,896 s | 4,418 MiB |

  Two wrong netlists of `serial_link.default` are not proved. With the 16 flops of the divided clock on the clock before the divider 8 outputs are undecided, and with the inputs of the multiplexer that the divided clock selects swapped, one is. The random runs find neither difference: the link sends nothing before its registers are set.
- **Aggregates.** None of the four designs has a `?:` over an unpacked array with a condition that may be x (`TwoState`), so the plain merge changes nothing for them.
- **The Word IR** (`equiv.frontend`), 6 threads, the Word IR that `elaborate` makes of each design, with its black boxes. CPU is that of the whole run with the elaboration, and the machine had other jobs:

  | Design | Claims | Outputs proved | Work of the proof engine | Steps of the certificate | CPU | Peak memory |
  |---|---|---|---|---|---|---|
  | `ibex.minimal` | 2,401 | 394 of 394 | 105,947 | 98,719 | 23 s | 472 MiB |
  | `cv32e40p.default` | 2,648 | 232 of 232 | 158,003 | 114,461 | 38 s | 648 MiB |
  | `cva6.default` | 39,440 | 10,499 of 10,499 | 3,047,399 | 1,581,925 | 1,761 s | 2,955 MiB |
  | `ibex.full` | 63,936 | 394 of 394 | 44,060,871 | 2,822,926 | 3,019 s | 2,434 MiB |
  | `cvfpu.full` | 7,152 | 73 of 73 | 9,256,764 | 1,925,838 | 2,619 s | 2,770 MiB |

  No claim rests on a fact. `ibex.full` needs the narrow sums. Gold computes the sum of the single-cycle multiplier in 35 bits, with the product behind an extension and a `case` that gives it its default again, and the Word IR in 34 bits. With one circuit on both sides the pairs of bits that depended on each other, and kept one thread busy, are gone.
- **Large designs against the Word IR** (6 threads on a host with 28, with a mean load of 74 to 88 from other jobs, so the wall times are upper bounds). All outputs of each are proved.

  | Design | Register bits | Gates of the step | Claims | On chosen values | Outputs proved | Wall | CPU | Peak memory |
  |---|---|---|---|---|---|---|---|---|
  | `vortex.default` | 106,951 | 2.7 million | 99,926 | 0 | 4,897 of 4,897 | 85 s | 99 s | 1,904 MiB |
  | `caliptra.core` | 569,716 | 23.6 million | 431,177 | 306 | 3,818 of 3,818 | 1,441 s | 2,870 s | 14,593 MiB |
  | `redmule.default` | 759,005 | 61.9 million | 686,380 | 0 | 7,007 of 7,007 | 2,055 s | 7,266 s | 13,829 MiB |

  Products decide these runs, and no search proves them: the two sides have to be one graph. Structural hashing [@kuehlmann02] merges two multipliers only when they add the same rows, and a counter tree with one row more has no inner point in common with the other one. Three things make the rows the same:

  | What | Example | Without it | With it |
  |---|---|---|---|
  | the arithmetic of the encoder folds gates that are a constant or one of their operands (`blast/arith.rs`, `blast/mul.rs`) | a quotient by 128 plus 1, times 32 bits: 16 rows in gold, 10 in the Word IR | 27 of 48 bits open after 4.2 million units of work | 37 units, no solver call |
  | a sum takes the low bits of a wider product as its rows ([Sums](/design/frontend-and-synthesis/multiplier-architecture/#sums)) | a reduction modulo 3,329 (`x - q * 3329` with `q` from a product) | 12 bits proved with 2.9 million units | 0 units |
  | chosen values are asked before a long search ([The effort](#the-effort)) | a 32 by 32 multiply-add whose operands are array reads that can be out of range, 93 claims | no answer in the first question | 8,434 units |

  With free values the last one is a product under a condition. The claims of `caliptra.core` that are no products, four parity bits of memory banks and five bits of a load unit and a memory, are of this kind too.

  The registers of `caliptra.core` show why the declared names come first in [the register map](#the-register-map). Without them 368 bits have no entry and some have a wrong one, because the flops of one core are modules of their own. The samples then take 500 to 1,300 s, and 43,879 claims fail behind the entries that are wrong.
- **`caliptra.core` against our Sky130 netlist** (6 threads, with a mean load of 69 from other jobs, so the times are upper bounds): 3,818 of 3,818 outputs and all 431,026 claims are proved, in 4,396 s with 11,227 s of CPU and 10,756 MiB. 363 claims rest on chosen values and 58 on facts. Two forms of sums need rules of their own in the proof engine, and without them 99 claims stay open and 430,656 rest on these:

  | Claims | What | What closes them |
  |---|---|---|
  | 62 | four registers that take a product and a random word, in 24 or 46 bits. Two such sums have equal low 14 bits, and the netlist has these of one of them only | [the missing low bits](#the-effort), one register at a time |
  | 37 | a divider with four quotient bits in a step, whose sums are made from each other | [the rows with a common sign](/design/frontend-and-synthesis/equivalence/#the-self-check) |

  149 register bits have no entry in the map (`EQV0035`). The claims that read them are proved with a free value for each.
- **`pulp_c910` against our Sky130 netlist** (6 threads, a load of 29 to 61 from other jobs, so the times are upper bounds): 3,468 of 3,468 outputs and all 100,223 claims are proved, for free values and without facts, in 1,192 s with 3,049 s of CPU and 5,447 MiB. The certificate has 2,101,588 steps and 21 words. Each clock edge can come in any order.

  Two claims need a method of their own: the flags that say whether a load or a store has the address of a younger load in the queue. Gold has the OR over the 16 entries, each with a comparison of two numbers of 7 bits, one or two comparisons of an address of 36 bits and the overlap of 16 byte enables. The netlist takes the products of up to three entries together and has parts of an address in each factor. For the load all 32 overlaps have an equal node in the netlist, but only 10 of the 16 comparisons of numbers, 8 of the 32 products and no entry as a whole, and no OR over entries for either claim. On the logic of the two claims alone (21,500 nodes, 2 to 4 threads, 4,096,000 conflicts for repeated calls):

  | | Open claims | Units of work | Wall |
  |---|---|---|---|
  | the whole ORs | 2 | 4,122,680 | 183 s |
  | the whole ORs, four times the conflicts | 2 | 16,384,775 | 577 s |
  | [their products](/design/frontend-and-synthesis/equivalence/#the-self-check) | 0 | 147,694 | 3 s |

  Most of that work, 124,000 conflicts, goes to the two pairs near the top of the ORs, which get their calls first. The proof has 5,678 gates of its own and 2,945 steps, 800 of them for the solver of the checker. The cleared solver matters: one product of the first claim stays open in calls of up to 16,000 conflicts after the others, and takes fewer than 2,000 on a solver that has not seen them.
- **`bsg-manycore.pod_1x1` against the Word IR** (6 threads, a mean load of 137 from other jobs, so the times are upper bounds; the clocks are `clk_i` and a bit of `pod_tags_i`): 243,760 of 243,760 outputs and all 736,442 claims are proved in the first question, in 1,560 s with 2,128 s of CPU and 12,316 MiB. 675,924 claims are copies of others, so the question needs 206,000 conflicts, none of them in repeated calls, and 70 s of CPU. The certificate has 11,024,576 steps and 384 words, three for each of the 128 tiles.

  With each claim asked by itself the question takes 30.7 million conflicts and 2,525 s of CPU, and the run 4,106 s and 15,835 MiB. The certificate has the same size then, and the checker the same work (671 and 648 s of CPU). What is left grows with the design: the runs that define the outputs (977 s of CPU), the checker, and the encoders of the step and of the cover model, which use one thread (85 and 127 s of CPU).

  A tile has a fused multiply-add, `a * b + c` in 49 bits. Gold computes the product in the width of the sum, so its rows are in the counter tree of the sum. In the Word IR the product has 48 bits and an extension, which makes it an addend with a final adder of its own ([Sums](/design/frontend-and-synthesis/multiplier-architecture/#sums)). The two trees share few counters: for this expression alone 44 pairs stay open after the sweep, and a word proves them. With the product in a signal of 48 bits in the source the two sides are one graph, and no conflict is needed. In the tile 38 claims are over the top carry of the sum. Two rules of the proof engine decide them, [the carries that an open goal reads](/design/frontend-and-synthesis/equivalence/#the-self-check) and the number of words of a round, which grows with the open pairs. Without both, 7,277 claims and 12,109 inputs of memories in the reset phase stay open after 260.8 million conflicts. The logic of the multiply-add alone, in copies with inputs of their own (6 threads, one question with the effort of a first one):

  | Copies | Equal claims | Words of a round | Carries | Open claims | Conflicts, thousands | Wall |
  |---|---|---|---|---|---|---|
  | 1 | | 64 | none | 38 of 158 | 4,557 | 72 s |
  | 1 | | by open pairs | those that are read | 0 | 143 | 3 s |
  | 16 | each asked | 64 | all | 0 of 2,528 | 4,217 | 45 s |
  | 64 | each asked | by open pairs | those that are read | 0 of 10,112 | 9,605 | 79 s |
  | 128 | each asked | by open pairs | those that are read | 0 of 20,224 | 19,487 | 138 s |
  | 16, 64, 128 | asked once | by open pairs | those that are read | 0 | 143 | 4 s |

  With 64 words and 64 copies the first round proves a word of 50 bits in each copy. Its top bit waits for the word of the product, but the words with the open top bit are the longest, so they take all places of the next round, and the search ends. The last row has the rule for [equal goals](/design/frontend-and-synthesis/equivalence/#the-self-check), which the engine always uses: what is searched does not grow with the copies. The steps in the certificate and the work of its checker do, because each copy has its own.
- **`cvfpu.full` against the Word IR** has a number format in 4 bits, of which 9 values exist. In the other states gold reads its tables outside their rows and computes with undefined words. 6,238 claims hold for free values, and 914 rest on chosen ones: outputs, bits of the four dividers and operand bits of the multiply-adds. Gold takes signals of the Word IR there, so its side holds a copy of the logic of the Word IR, and what has to be proved are [equal nodes of one side](/design/frontend-and-synthesis/equivalence/#the-self-check). What the values need, on the question of 855 claims that has all claims which read an undefined bit (6 threads, the same effort for each):

  | Without | Open claims |
  |---|---|
  | nothing (2.2 million units of work, 1.1 million steps) | 0 |
  | the free inputs of [arithmetic](#arithmetic-on-an-undefined-word) | 51 |
  | the [word](#free-values-of-the-word-ir) that decides between signals that agree | 68 |
  | the rule for gates that alone see a bit | 35 |
  | more than 8 signals that agree with a gate | 68 |

  17 bits of the arithmetic results take a signal, in the biases `2**(exp_bits - 1) - 1`. The other 6,232 keep what the circuit gives. A fused sum has these inputs at its root only, and a bias inside a sum with inputs of its own closes no more claims.

## Limits

- **All registers of one moment change together.** The check has no run in which a register has its new value and another one, which took its value at the same moment, still has the old one for a third register. A simulator can have it: the updates of one time step have no order, and a clock that one of them makes can start a process in between. With a multiplexer that hands `clk` on, or two ports that change together, the registers of one moment can be on several edges. A chip has it when a hold check fails. The proof needs this for every register that is wider than a bit: its bits are one update in the RTL and a flop each in the netlist.
- **A clock has one level for all readers at one moment**, in both designs. That is a part of the same hold check.
- **Settled values of clocks.** The check compares the values that the logic of a made clock settles at. It does not see a glitch of this logic.
- **A made clock in the reset phase.** Nothing is known about how often it ticks there. A register that is right only after an edge of a made clock stays open.
- **Differences of designs with made clocks.** The runs are random, so a difference that needs a rare input stays undecided.
- **One value for a stored x.** Gold reads a register as one value. A netlist that resolves one stored x in two ways, for example the register as 0 and its copy as 1, is right by the [semantics](/design/equivalence-check/semantics/), and the bits that read it are undecided (`tests/it/dont_care_cert.rs`).
- **Copies of flops.** A netlist with a copy of a flop that the record does not relate to it is not proved.
- **States out of reach.** A state that no run reaches can fail a claim. Only the facts that the RTL states rule such states out.
- **A constant register without its asynchronous reset.** A right netlist can stay unproved when a register never leaves its reset value and its flop has no asynchronous reset. The flop is then no entry in a step without the edge. The constant is one, but the samples cannot tell the two apart, and the search can keep the flop. With the constant as the entry the netlist still reads the flop, and what reads it stays open, because no claim says that the flop is constant.
- **A wrong entry of the record.** It cannot make a wrong verdict. One that no run of the samples contradicts and that is no entry of a flop is not left out, so what reads it stays undecided: a line about a register that the netlist does not have and that only a rare state refutes, for example. Several wrong lines that contradict each other can cost a proof too.
- **The list of differences.** The search ends with the first generation of runs that shows a difference, so a run that says `different` can leave a wrong output undecided when only a rarer state shows it.
- **A value that is not found.** The values of undefined bits come from a simulation of 1,024 patterns. With a wrong one the claim still holds, but two sums behind it are two different sums in a state where gold is undefined. Two sums that are equal only because of what a condition far above excludes are no word for the engine, and the claim stays open. The same holds for a shift by an undefined amount and for a comparison of undefined words, which have the value of the circuit.
- **Deep states.** The search takes some thousand steps from reset. A difference that needs a long program, such as one that turns on a unit, fills its registers and then reads them, can stay undecided.
- **A stop loses the proofs.** A run that the guard `equiv.time_s` stops before the certificate is checked proves no output. `equiv/points.tsv` and `EQV0033` name the claims that had no answer (`open`) then, and those that failed. A claim that was proved for a step has the status `step`: nothing says yet that what it rests on holds. A claim with two halves ([Several clocks](#several-clocks)) has the status of the one that is not proved. Which claims have an answer depends on the time, unlike every other output of the check.

## What would change it

- A design whose claims need the result of a shift or of a comparison of undefined words: then inputs for these too, by the rule of [arithmetic](#arithmetic-on-an-undefined-word). That is a change of the encoder, which is trusted.
- A design with more undefined bits in its arithmetic than the values here find: then a better search for them, or a claim that carries its condition through the logic, which has no need of a choice. On `cvfpu.full` 3,617 claims have a condition of their own, with up to 740,000 gates, so it would take 22 million gates.
- A core whose errors the runs do not reach: then longer runs with the gates that change only, runs that a claim that fails steers by the registers that it reads, or a program that the user gives.
- Netlists of another tool, or a flow that copies registers and does not record it: then the entries of flops have to come from samples, as those of the gold bits do. Retimed registers need more than that.
- An OR with more than 64 products, such as a queue with that many entries, or one that is no claim itself but deep under many: then the [products](/design/frontend-and-synthesis/equivalence/#the-self-check) of a part of it at a time, or those of a pair.
- Two products that have different rows on the two sides, or a multiplier whose top bits stay open: then a rule of the proof engine for the range of a product, with its check, or a record of the range that synthesis used.
- A netlist that relies on facts that the RTL does not state, such as a range of a counter or a relation between registers of two modules: then facts from the samples or from the record of synthesis. The rule of the checker takes any list of values of a group of flops, but a long list is dear, so a range of a wide counter needs another form.
