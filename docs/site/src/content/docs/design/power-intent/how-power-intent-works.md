---
title: How power intent works
description: What power intent and UPF are, why they are a separate file, and how domains, supplies, states, strategies and cell mappings fit together, with a worked two-domain example.
---

## Overview

A chip is not one block on one supply. Some blocks run at another voltage. Some are switched off while the rest runs. Some keep a few registers alive while they sleep. The RTL says none of this. It describes logic, and it assumes every gate always has power.

Power intent is the description of the missing part: which instances share a supply, how the supplies are wired and switched, which states are legal, and what protects the signals between blocks that can be in different states. The standard format is UPF, IEEE Std 1801-2018 [@ieee1801-2018]. A UPF file is a Tcl script that runs once and builds a description of the intent.

This page explains the ideas, from the first one up. It is not a reference. The commands and what we read are on the [UPF reference](/formats/upf/). Why we built the reader the way we did is on the [power intent design page](/design/power-intent/). The last section walks through a small two-domain design from the repository.

## Why power intent is a separate file

The RTL is a model of function. It has no supply pins and no voltages. A gate in RTL is "on" for as long as the simulation runs.

The same RTL can be powered in many ways. One chip may put a block on a switched supply. Another chip may reuse the block on the always-on rail. The block did not change, but the chip around it did. If the powering lived in the RTL, every such choice would be an edit of the logic, and a reviewer would have to check that the logic still means the same.

So the intent is kept next to the design and is applied to it. The standard says UPF applies to a design as it changes from an abstract functional model to a concrete physical one, so the intent has to make sense for both the RTL and the netlist [@ieee1801-2018, p. 23].

```mermaid
flowchart TD
  rtl["RTL or netlist: function, hierarchy"] --> tool["Tool"]
  upf["UPF: domains, supplies, states, strategies"] --> tool
  lib["Cell library: supply pins, power roles"] --> tool
  tool --> out["Design with power cells, rails and checks"]
```

The two files meet in the hierarchy: UPF names instances, ports and nets of the design by their hierarchical names.

## Power domains

A power domain is a set of instances that are powered the same way [@ieee1801-2018, p. 28]. It is defined at a scope (an instance of the hierarchy) and names the top instances of the domain. Everything below those instances is in the domain too, unless it is excluded or named by another domain. An instance belongs to exactly one domain, and after all commands have run, an instance with no domain is an error [@ieee1801-2018, p. 29].

```mermaid
flowchart TD
  top["top (always on)"] --> a["u_in, u_ff_in, glue logic"]
  top --> sw["u_sw (switched block)"]
  sw --> g["gates and flops of u_sw"]
```

```tcl
# One domain for the whole design except u_sw, one for u_sw.
create_power_domain PD_TOP -elements {.} -exclude_elements {u_sw}
create_power_domain PD_SW  -elements {u_sw}
```

The element `.` means the instance of the current scope. A domain that covers the scope and everything not given to another domain is the top domain of that scope. Domains that share a primary supply set can be grouped into a composite domain, so that one strategy or mapping command applies to each of them [@ieee1801-2018, p. 29; @ieee1801-2018, p. 107].

```tcl
create_composite_domain PD_ALL -subdomains {PD_A PD_B}
```

## The supply network

The domains say who is powered together. The supply network says what powers them. It is a separate structure, built apart from the domains, so several domains can share a rail [@ieee1801-2018, p. 31].

- A **supply port** is a connection point on the boundary of a block, such as a pin that the package or the parent drives.
- A **supply net** carries a supply from a source to its loads. Its source is a port, a power switch or the output of a hard macro.
- A **power switch** has input supplies, an output supply and a control. It passes an input to the output while its control expression says so, and the output is off otherwise [@ieee1801-2018, p. 121-123].

Instances do not connect to nets one by one in the description. They connect to a **supply set**: a bundle of supply nets with a function each. A supply set has six functions: `power`, `ground`, `pwell`, `nwell`, `deeppwell` and `deepnwell` [@ieee1801-2018, p. 32]. Most files use only `power` and `ground`. A function can be used wherever a net can.

Each domain has a **primary supply set**, the supply of its instances. A supply set handle is a named, local supply set of a domain, a switch or a strategy. The handle `PD_SW.primary` is the primary supply set of the domain `PD_SW`, and a global supply set is tied to it with `associate_supply_set`.

```mermaid
flowchart TD
  rail["VDD_LOW (port)"] --> sw["power switch, control sw_en"]
  sw --> net["VDD_SW (net)"]
  net --> ss["supply set SS_SW: power = VDD_SW, ground = VSS"]
  ss --> handle["PD_SW.primary"]
  handle --> inst["instances of PD_SW"]
```

```tcl
create_supply_net VDD_SW
create_supply_set SS_SW -function {power VDD_SW} -function {ground VSS}
associate_supply_set SS_SW -handle PD_SW.primary
```

## Power states

A supply is not constant. A source can change its voltage, and a switch can turn its output off. The **supply state** of a net or supply set function has a state value (`OFF`, `UNDETERMINED`, `PARTIAL_ON` or `FULL_ON`) and, for the two "on" values, a voltage [@ieee1801-2018, p. 44].

A **power state** is a name for a condition of an object: a supply set, a domain, a composite domain, a group, a model or an instance. Its definition is an expression. For a supply set the expression talks about supply states. For a domain it talks about the power states of its supply sets and about logic signals, such as the control of a switch [@ieee1801-2018, p. 45]. Power states are defined in terms of other power states, so a chain builds up from supply states to domain states [@ieee1801-2018, p. 49].

```mermaid
flowchart TD
  s1["Supply states: VDD_SW is OFF or FULL_ON 1.2 V"] --> s2["Power states of supply sets: ON, OFF"]
  s2 --> s3["Power states of domains: RUN, SHUT"]
  s3 --> s4["Legal combinations of domain states"]
```

A state can be marked illegal, and a set of states can be marked complete. Both shrink the combinations that can happen. A **state transition** names a move from one state to another and says if it is legal or not [@ieee1801-2018, p. 51]. A **state group** collects power states of objects in or below one scope, such as the modes of a whole chip [@ieee1801-2018, p. 119].

This is how the intent tells which crossings are dangerous. Two of the four areas that the standard names are about crossings [@ieee1801-2018, p. 42]:

- If the driver is off while the receiver is on, the receiver input floats. That needs isolation.
- If driver and receiver run at different voltages, a signal level may not be read right. That needs level shifting.

Given the legal states of the two domains, a tool can tell for each pair of connected ports whether such a state can occur. A crossing where the driver can be off while the receiver is on needs isolation. A crossing where both sides can be on at different voltages needs a shifter. A crossing where both sides always match needs nothing.

```tcl
add_power_state -supply PD_SW.primary \
  -state {ON  -supply_expr {power == {FULL_ON 1.2} && ground == {FULL_ON 0.0}}} \
  -state {OFF -supply_expr {power == OFF && ground == {FULL_ON 0.0}}}
```

## Strategies at the crossings

A **strategy** is a rule that says what protects a kind of crossing. It does not say which cell to use. It says what the cell must do, where it goes, what controls it and what powers it. Four kinds exist [@ieee1801-2018, p. 42].

```mermaid
flowchart TD
  drv["Driver in domain A"] --> ls["Level shifter: A voltage to B voltage"]
  ls --> iso["Isolation: clamp when A is off"]
  iso --> rcv["Receiver in domain B"]
```

**Isolation** (`set_isolation`) is a cell that acts like a buffer in normal mode and drives a fixed value in isolation mode [@ieee1801-2018, p. 29]. The strategy sets the clamp value (`0`, `1`, `Z`, `latch` or a value), the enable signal and its active level, the supply of the cell and the location. The location is one of `self`, `other`, `parent` or `fanout` [@ieee1801-2018, p. 160].

**Level shifting** (`set_level_shifter`) translates a signal between two voltages. The rule is `low_to_high`, `high_to_low` or `both` (the default): `low_to_high` applies to a port whose driver supply has a lower voltage than its receiver supply [@ieee1801-2018, p. 169]. It names the input and output supply sets.

**Retention** (`set_retention`) keeps a register value while its domain is off. It names the retention supply and, for a balloon-style cell, the save and restore controls. A balloon-style cell copies the value into a second latch on save and back on restore. Other styles keep the value in the main latches and have a retention condition instead [@ieee1801-2018, p. 30; @ieee1801-2018, p. 185].

**Repeaters** (`set_repeater`) are buffers that strengthen a long signal, placed in a chosen supply [@ieee1801-2018, p. 181].

By default a strategy asks a tool to add cells. The option `-instance` says that the cell is already in the netlist: it pairs a cell instance with the port it protects. Then the strategy describes the cell that is there, and a tool can compare the two.

```tcl
set_isolation iso_sw -domain PD_SW -applies_to outputs -clamp_value 0 \
  -isolation_signal iso_en_n -isolation_sense low \
  -isolation_supply SS_TOP -location parent \
  -instance {{u_iso_y0 u_sw/y0} {u_iso_y1 u_sw/y1}}
```

### Which strategy applies

Several strategies can match one port. The standard picks one in two stages [@ieee1801-2018, p. 73]:

1. **By what the strategy names.** The most specific wins: a part of a multi-bit port, then a whole port by name, then the ports of a named instance, then the ports of a domain.
2. **By options.** If a tie is left, a strategy with `-no_isolation` (or `-no_shift`) wins, then one with both `-source` and `-sink`, then one with one of them, then one with none.

The exclude options do not count in either stage. If the two stages leave no single answer, it is an error [@ieee1801-2018, p. 75].

## Mapping to cells

A strategy says what to do. The library has the cells. Two kinds of command join them.

- `use_interface_cell` gives a list of library cells for an isolation or level shifter strategy, and can map ports of the strategy to pins of the cell [@ieee1801-2018, p. 203].
- `map_retention_cell` limits the cells that a retention strategy can use [@ieee1801-2018, p. 148]. Repeaters have `map_repeater_cell`.

Clause 7 adds cell definitions: `define_isolation_cell`, `define_level_shifter_cell`, `define_retention_cell`, `define_power_switch_cell`, `define_always_on_cell` and `define_diode_clamp`. They state what a library cell is and which of its pins have which role. They do not change the library [@ieee1801-2018, p. 205].

The library already has most of this in Liberty. A cell lists its supply pins and their types, the function that says when its outputs are off (`power_down_function`), and the pin roles of isolation and level shifter cells: which pin enables, which carries data. With them a tool can check that a chosen cell is an isolation cell, has one enable, and is powered from the supply the strategy gives. Liberty attributes such as `pg_type` and `related_power_pin` also stand for UPF port attributes [@ieee1801-2018, p. 69]. How the data is kept is on the [low-power cell data](/design/library-and-delay/low-power-cell-data/) page.

## Successive refinement

Power intent is not written once. It grows with the design, and each stage adds commands [@ieee1801-2018, p. 52]:

```mermaid
flowchart TD
  c["Constraint UPF: atomic domains, what to retain, clamp values, legal states and transitions"] --> k["Configuration UPF: strategies for this use of the block"]
  k --> i["Implementation UPF: supply network, switches, control of the cells"]
```

- **Constraint UPF** belongs to an IP block. It states facts that hold wherever the block is used [@ieee1801-2018, p. 53].
- **Configuration UPF** adds strategies for one system, because there the block needs isolation, shifters or retention [@ieee1801-2018, p. 54].
- **Implementation UPF** adds the supply network and the control logic, the details that drive the build [@ieee1801-2018, p. 54].

Later commands refine earlier ones with `-update`. The first command for an object does not have it, and a later one does [@ieee1801-2018, p. 79].

A block can bring its own UPF into a chip. `load_upf -scope` runs the file in the scope of the instance named, so the names in it are relative to that instance [@ieee1801-2018, p. 145]. A self-contained block file defines its own top domain and states what it assumes about the supplies of the logic around it [@ieee1801-2018, p. 54].

```tcl
load_upf cpu.upf -scope u_cpu
```

## Where power intent acts in a flow

Every step that touches cells, nets or placement has a duty towards the intent. This table says what the duty is and what the repository does.

| Step | What the intent asks | In this repository |
|---|---|---|
| Read and keep | Run the Tcl, resolve names against the design, keep the result | Done. The reader resolves, keeps and writes the intent. |
| Synthesis | Insert cells for the strategies and map each domain with its own library supplies | No. Synthesis does not read UPF, and it refuses a design with more than one domain. |
| Floorplan | One voltage area per domain, a power grid per domain, switches placed in their domain | Partly. The supply nets of the power grid and the pad ring are checked against the nets that the intent declares. Voltage areas, grids per domain and switch placement are not built. |
| Placement and buffering | Keep new cells in the domain of the cell they serve | No. A step that is not domain-aware refuses a design with more than one domain. |
| Timing | Use the voltage of each domain | No. No timing step reads the intent. |
| Sign-off | Check every crossing, prove the design equal with power aware rules | No. Crossings are not checked, and the equivalence check does not model power. |

The refusal exists because a step that adds, moves or removes cells with no domain rule can put a cell in the wrong domain, and a refused run costs less than a wrong chip. A design with no UPF, or with one domain that names nothing below the top-level ports, runs unchanged. The reasons are on the [design page](/design/power-intent/).

## What the RTL can carry

Clause 5.6 lets some UPF attributes sit in the HDL as attributes with the prefix `UPF_`, or in the Liberty model [@ieee1801-2018, p. 67]. They are design and port attributes. Examples are `UPF_is_hard_macro` and `UPF_is_soft_macro` for blocks, and for ports `UPF_clamp_value`, `UPF_pg_type`, `UPF_driver_supply` and `UPF_is_analog`. They describe a model or a port. They do not create domains or strategies, and when deciding which command wins, they count as if a `set_port_attributes` or `set_design_attributes` command had been given [@ieee1801-2018, p. 69].

The HDL packages of clause 11.2 are for simulation. They give a testbench, a checker or a model access to the objects of the intent while the simulation runs [@ieee1801-2018, p. 323]. They matter for power-aware simulation and not for implementation.

Our Verilog reader refuses a `UPF_` attribute in a netlist (`VLG0007`). Power intent comes from UPF only, so an attribute that the reader dropped would be intent lost without a trace.

## Worked example

The repository has a two-domain design for tests, in `crates/craft-testdata/data/upf/two_domain/`. The netlist `top.v` has an always-on top and a block `u_sw`. The block has two outputs, `y0` and `y1`. In the netlist, each output has a hand-placed isolation cell, and `y0` has a level shifter before its isolation cell. The file `top.upf` is the intent for it.

```mermaid
flowchart TD
  in["in0, in1, clk"] --> top["PD_TOP at 1.8 V: u_in, u_ff_in"]
  top --> sw["PD_SW at 1.2 V: u_sw"]
  sw -- y0 --> ls["PD_TOP: u_ls_y0, level shifter"]
  ls --> iso0["PD_TOP: u_iso_y0, isolation"]
  sw -- y1 --> iso1["PD_TOP: u_iso_y1, isolation"]
  iso0 --> out["PD_TOP: u_g_out, u_ff_out0"]
  iso1 --> out1["PD_TOP: u_ff_out1"]
  sws["power switch sw_sw, control sw_en"] -. powers .-> sw
```

The file in words:

**Version.** `upf_version 3.1` is the version the standard defines.

**Domains.**

```tcl
create_power_domain PD_TOP -elements {.} -exclude_elements {u_sw}
create_power_domain PD_SW -elements {u_sw}
```

`PD_TOP` is everything from the top instance down, except `u_sw`. `PD_SW` is `u_sw` and everything below it.

**Supply ports and nets.** Three supply ports sit on the top: `VDD`, `VDD_LOW` and `VSS` (the voltages come from the power states below). Four nets are made: `VDD`, `VDD_LOW`, `VSS` and `VDD_SW`, the switched rail. `connect_supply_net` joins each port to the net of the same name. `VDD_SW` has no port. The switch drives it.

**Supply sets.** `SS_TOP` has power `VDD` and ground `VSS`. `SS_SW` has power `VDD_SW` and ground `VSS`. `associate_supply_set` makes them the primary supply of `PD_TOP` and `PD_SW`. From here, instances of `u_sw` run from `VDD_SW`, and the rest of the design from `VDD`.

**Power switch.** The switch `sw_sw` is created in the scope of `PD_SW`, which is the top. Its input port `vin` connects to the net `VDD_LOW`, its output port `vout` to `VDD_SW`, and its control port `ctrl` to the top input `sw_en`. The state `on` connects the input when `ctrl` is high. The state `off` is when `ctrl` is low, and the output is then off. The netlist has no switch cell, because the library has none, so the command has no `-instances`.

**Isolation.** The strategy `iso_sw` covers the outputs of `PD_SW`. Each output is clamped to 0 while `iso_en_n` is low. The cells are powered by `SS_TOP`, because `PD_SW` is off when they have to hold. They sit in the parent (`-location parent`), which is the top. The `-instance` list names the two cells that are already in `top.v`, and the output each protects.

**Level shifter.** The strategy `ls_sw` covers only `u_sw/y0`. The rule is `low_to_high`: the driver is at 1.2 V, the receiver at 1.8 V. The input supply is `SS_SW` and the output supply is `SS_TOP`. The cell is `u_ls_y0`, also in the parent. Output `y1` also goes from 1.2 V to 1.8 V but has no shifter in this test design, so a crossing check would report it.

**Power states.** First the supplies. `PD_TOP.primary` has one state, `ON`, with power at 1.8 V and ground at 0 V. `PD_SW.primary` has `ON` (1.2 V) and `OFF` (power off, ground at 0 V). Then the domains. `PD_TOP` is in `RUN` when its supply is `ON`. `PD_SW` has two states: `RUN` when its supply is `ON` and `sw_en` is 1, and `SHUT` when its supply is `OFF` and `sw_en` is 0. In `SHUT`, `iso_en_n` has to be low for the isolation cells to hold the outputs of `u_sw` at 0; the file does not state this link.

The file has domains, a supply network, a switch, power states and two strategies with the cells they describe. It has no retention, repeaters, transitions, groups, cell mappings or `load_upf`.

## Where to read more

- [UPF reference](/formats/upf/): the commands we read, the codes and the record.
- [Power intent design page](/design/power-intent/): decisions, evidence and what would change them.
- [Low-power cell data](/design/library-and-delay/low-power-cell-data/): the Liberty side.
- [Glossary](/reference/glossary/): isolation, level shifter, retention, supply set and the other terms.
