---
title: Power intent
description: UPF as the one source of power intent, the sandboxed reader, the candidates kept for the connectivity step, the guard and the extension points.
---

## Overview

Power intent says which parts of a design run on which supply, how supplies switch, and what protects the signals between them. We read it from UPF, IEEE Std 1801-2018 [@ieee1801-2018], and keep it as one record that every multi-voltage step reads. This page records the decisions behind the reader (`sc-upf`), the interpreter it runs on (`craft-tclcore`) and the checks around them. The file formats are on the [UPF reference](/formats/upf/). [How power intent works](/design/power-intent/how-power-intent-works/) explains the ideas from the first one up.

```mermaid
flowchart TD
  files["UPF files"] --> tcl["Sandboxed Tcl (craft-tclcore)"]
  tcl --> model["Model of commands: file, line, scope (sc-upf)"]
  view["Design view: scopes, objects, supply pins"] --> tcl
  lib["Compiled library: supply pins"] --> view
  model --> record["Power intent record (extension)"]
  record --> guard["Guard on every step"]
  record --> conn["Connectivity step"]
  record --> wr["UPF writer"]
  record --> grid["Grid and pad ring check"]
```


## UPF is the one source of power intent

**Decision.** The power intent of a design is a UPF file, read, checked and kept. The power grid and the pad ring rules name supply nets that the UPF declares. We keep no power intent format of our own and no knob that restates UPF.

**Evidence.** The standard says that the result of reading UPF "can be expressed as a series of UPF commands" [@ieee1801-2018, p. 58], so one record can hold what the flow needs and a writer can hand it on. The grid and the pad rules know no domains; growing them into multi-voltage would mean a second format kept equal to the standard.

**Revisit when.** A step needs intent that UPF cannot hold.

## UPF runs as Tcl in a sandbox

**Decision.** A UPF file is a Tcl script. The reader runs it in the interpreter that flow scripts use, with every UPF command registered as a Tcl command that records into a model. The interpreter setup lives in the crate `craft-tclcore` (layer 1: the interpreter, its limits, typed errors and the table of Tcl commands), so `sc-upf` can use it without the application layers. `craft-tcl` keeps the binding to flow scripts. The SDC reader keeps its own subset evaluator.

- **No host services.** Files, processes, the clock, the environment, the event loop, channels and `source` are refused by name. `env` starts empty and the sandbox has no `info script`. A UPF file loads another file only with `load_upf`, through a resolver that the caller gives, relative to the loading file and under the folders the caller allows.
- **Limits.** Nesting of commands, the size of values, the stack of the interpreter thread and the nesting of `load_upf` (32 files) are bounded. A limit is a typed error with its own code.
- **One command at a time.** The reader splits a file into top-level Tcl commands (newline or semicolon outside braces, quotes and brackets) and evaluates them in turn, so every record has the file and the line of its top-level command. A command inside a procedure or a loop carries the line of the top-level command that ran it, because the interpreter keeps no line numbers.
- **Atomic commands.** A command checks everything, then records. A UPF error is a Tcl error that a file may catch, and a command "may partially complete" [@ieee1801-2018, p. 80]. We keep a caught error: the read still fails, so intent that a file stepped over is never dropped. Only errors raised by our commands count as typed; an `error` or `throw` of the script is a plain Tcl error.
- **No model on failure.** A failing read gives no model. A failing `load_upf -scope` restores the scope, the design top instance and the design top module.

**Evidence.** The standard asks for a full Tcl: "Compliant processors reading UPF files use full Tcl interpreters" [@ieee1801-2018, p. 58]. Real files use variables, `foreach`, `proc` and `expr`. Two other ways were rejected. A parser of commands without evaluation cannot read files that loop or use variables. A real Tcl through a C binding brings a C dependency, host services to lock down and a second Tcl in the repository. The interpreter and its pin are described on [flow scripts](/design/platform/flow-scripts/). Each Tcl command that the sandbox does not run is an error row of the table with the reason, and a test checks the table against the command table of the interpreter.

Gaps of the interpreter are fail-safe: a missing command is an error with its code, never a wrong result. The commands `format`, `lsearch`, `lsort`, `regexp`, `regsub`, `scan`, `lset`, `namespace` and `variable` are not in it. `load_upf -hide_globals` needs a namespace that hides the variables and the procedures of the caller, so it is an error (`UPF0073`): hiding the variables only would be a wrong result [@ieee1801-2018, p. 145].

**Revisit when.** Real UPF files need a missing command (it is added to the interpreter with a row and a test), or the SDC reader moves onto `craft-tclcore`.

## The file model and the resolution

**Decision.** One read takes a list of files and runs them in order in one interpreter, each from the design top instance. The result is a model of every command that ran, with file, line and scope. Values stay as written: defaults are accessors, so the writer and the checks see what the file said.

- **Scope is reader state.** `set_scope` changes the current scope [@ieee1801-2018, p. 190]. `load_upf -scope` also changes the design top instance and the design top module [@ieee1801-2018, p. 221]. A leading `/` is relative to the instance that `-scope` names. The model stores rooted names, never "the design top" as one value.
- **The design is an overlay.** Commands that take effect at once (`create_supply_port`, `create_logic_port`, `set_scope`, `load_upf`, `set_design_top`, `find_objects`) change what later commands see [@ieee1801-2018, p. 220; @ieee1801-2018, p. 222]. The reader looks up the objects that the file made first, then the design. The design reaches the reader through a trait (`DesignView`) that the caller implements and owns: scopes, objects, instance modules, port directions, the supply pins of library cells and object attributes, all sorted by name.
- **`find_objects` uses one index.** The command is not recorded [@ieee1801-2018, p. 141]. The reader builds one sorted table per scope on the first call, in parallel per scope and collected in scope order, with 12 bytes per object and no copy of names. A literal prefix of a pattern bisects the table, and a compiled pattern is cached for the read.
- **Element lists are roots.** An element list is kept as include and exclude roots, never expanded to leaves, and "absent" differs from "explicitly empty" [@ieee1801-2018, p. 76]. The checks that need all domain commands (precedence of domains, atomic domains) run after the files, on roots.
- **Refinement.** `-update` follows 5.10 [@ieee1801-2018, p. 79]: the identity of an object is its scope and name, the first command for an object has no `-update` and a later one has it.
- **Liberty supply pins** become implicit supply ports of the cells that have them [@ieee1801-2018, p. 221]. The view takes them from the [compiled library](/design/library-and-delay/low-power-cell-data/).

**Evidence.** The cost of `find_objects` was measured on a generated hierarchy (ignored measure test of the crate, own process, counting allocator):

| Design | Index and first search | One more `find_objects` and domain |
|---|---|---|
| 101001 scopes, 1.01 M leaves | 12 ms, 22.6 MB requested | 23.6 us, 13 KB |
| 1201 scopes | not measured | 21.3 us, 13 KB |

The cost of one more call does not depend on the size of the design, so a file with a loop over many domains costs the index once and then a small amount per call. Rejected: a design walk per call, which makes a loop over domains cost domains times design.

**Revisit when.** A design view cannot give sorted per-scope tables at the size of the target designs, or a flow reads UPF more than once per design (the index is per read).

## Names are hierarchy paths

**Decision.** A name is a hierarchical path (`HierPath`) with the UPF name form (rooted or relative to the scope) and, for a supply, a handle (`<name>.<function>`). The record never keeps text joined with `/`. A bit of a bus is a bit of a name, not part of its text.

A scope is an instance, and its name may take several segments of a path. `design.flatten` keeps an instance read from an escaped identifier, such as `u_core/alu`, as one scope. The lookup of a path tries the longest child name first and goes back to a shorter one when the rest of the path is not found, so a path that the design has is reached. The parent of a scope and the test "at or below" follow the instances, not the text. One walk does this for the reader and for the check of the record. It has its own stack. `design.flatten` refuses an instance name that reads as a path into another scope (`a/b` beside the instance `a` with instances of its own), so in its design each start of a path names at most one scope, and a path of n segments costs at most n (n + 1) / 2 bisections. Before `design.flatten` the design view refuses an instance name with the separator (`PWI0006`).

**Evidence.** The name rules of the standard are in 5.3.3 [@ieee1801-2018, p. 61]. The rest of the database names hierarchy the same way (see [hierarchy record](/design/platform/hierarchy-record/)), so a name can follow `uniquify` and `flatten` through the recorded hierarchy. The hook acts as follows.

`uniquify` stage and `design.flatten` keep the names valid. Before they commit, they build the view of the design before and after the change and check that every path of the record still reaches what it reached; a change that would lose a name is refused with the first names and the count (`PWI0013`) and the design stays as it was. A change that gets past the check in another way, a later edit of the same transaction for example, is reported by the hook of the record (`PWI0004`), and the record keeps the name, so nothing is dropped silently. A flattened design is read through the recorded hierarchy, so an instance path, a port or a net of a scope is the same name before and after. `uniquify` stage gives the copies of a module the attributes that UPF set for the module as a model, with a note (`PWI0007`).

A path of the record is collected by a serializer over the record, so a field added later that holds a path is checked without a change of the hook. When the hierarchy record did not change, the hook compares the pointer of the hierarchy tree and the copy links and does nothing else.

**Revisit when.** The standard adds a name form the path cannot hold.

## Strategies stay candidates

**Decision.** Isolation, level shifter, repeater and retention strategies are kept as candidates with the granularity class of each element: part, whole, process, instance, list, domain or transitive. Supply connections are kept the same way. The reader does not decide which strategy applies to which port.

**Evidence.** The precedence of strategies (5.7.3 to 5.7.9 [@ieee1801-2018, p. 72]) depends on the ports that cross domains, the driver and receiver supplies and the filters `-source`, `-sink`, `-diff_supply_only` and `-applies_to`. That is connectivity analysis over the design, so it belongs to the step that inserts or checks the cells, which can run it in parallel per port. What the reader does decide without connectivity: the identity of a strategy (its name is unique within its domain), the refinement of one by `-update` (5.10), the options that exclude each other and the supplies a strategy names. Retention elements are instances, processes, signals or names of `set_retention_elements`; a retention list in `-exclude_elements` is an error (`UPF0118`). The `-instance` pairs of a strategy keep the empty string as written, so an empty instance stays different from a missing one.

**Revisit when.** The connectivity step shows a rule that the reader can decide cheaper at read time.

## Netlist first

**Decision.** UPF is read on a design that came from a netlist with its hierarchy, before `uniquify` and `flatten`. Synthesis does not read UPF. A synthesized netlist with its hierarchy and the UPF go into place and route.

**Evidence.** Hierarchical synthesis that keeps domain boundaries needs its own design: inlining, logic optimisation, removal of unread logic, clock gating and mapping would each need the scope that a cell came from. It is the first extension point below.

**Revisit when.** The redesign of hierarchical synthesis starts.

## The `UPF_` attributes of a netlist are refused

**Decision.** A Verilog netlist that carries a `UPF_` attribute is an error (`VLG0007`) that names the attribute and the object. Other attributes stay ignored. An escaped name and a comment do not hide the attribute.

**Evidence.** Clause 5.6 defines such attributes as power intent that the file would carry [@ieee1801-2018, p. 67]. The reader reads power intent from UPF only, so an attribute it dropped would be silent intent. A two-domain netlist and its UPF, written by us with hand-placed isolation and level shifter cells of the sky130 library, test the refusal and the read.

**Revisit when.** Reading `UPF_` attributes of a netlist gets its own step; the attribute then becomes intent with the rank 5.7.7 gives it.

## The guard

**Decision.** A step that is not domain-aware cannot keep a power intent record valid. One predicate, called by every step that adds, moves or removes cells or nets, passes when there is no record, or when the record names nothing below the top-level ports and has one power domain. Otherwise the step refuses with a code that names the step and the domains. A design without UPF keeps its behaviour exactly, with no record and no made-up default domain.

**Evidence.** Buffering, clock tree synthesis, optimisation, tap and fill, placement and synthesis create, move or remove cells with no domain rule, and the scope of a new cell comes from its name prefix, so it could land in the wrong domain. A refusal costs a flow that cannot run; a silent step costs a wrong chip. With a multi-domain record the flow can read, check, report and write the intent, and the steps that are not domain-aware cannot run.

The flag is `keeps_power_intent` in the metadata of a command. The session runner calls the guard before every command that is a mutation and does not carry the flag (`PWI0014`), so every entry (flow, script, interactive, hook) goes through it; queries never need it. The record is read, never the design, so the cost does not depend on the design size. The commands that carry the flag change no cell or net or follow the record themselves: `io.read_upf`, `uniquify` stage, `design.flatten`, `design.block`, `lib.load`, the readers of SDC, SPEF, SAIF, waveforms and route guides, `io.write_spef`, `route.extract`, `power.replay`, `timing.scenarios`, `timing.set_io_latency`, `floorplan.tracks`, `floorplan.pin_rules` and `floorplan.pdn`. `floorplan.place_pads` and `floorplan.finish_io` add instances, so they do not carry it, and they check the pad rules too.

**Revisit when.** A step becomes domain-aware (it drops its call of the guard in the same change), every step is domain-aware, or a step needs a finer rule than "one domain, nothing below the top".

## Refusals

**Decision.** Each of these is an error with its own code, never a silent drop:

| Refused | Code | Reason |
|---|---|---|
| A command that is not a UPF 1801-2018 command | `UPF0001` | A tool-specific command and an unknown command cannot be told apart without a list of other tools, so there is one code. |
| `set_isolation_control`, `set_retention_control`, `map_isolation_cell`, `map_level_shifter_cell` | `UPF0002` | Commands of earlier versions that the 2018 text does not define. |
| `-model`, `-models` and `-lib` | `UPF0045` | They need the model form resolved through the recorded definitions. |
| `load_upf -hide_globals` | `UPF0073` | See the interpreter above. |
| A second `io.read_upf` on a design that has a record | `PWI0001` | Refinement across reads is an extension point. |
| A `UPF_` attribute in a netlist | `VLG0007` | See above. |

A `upf_version` other than 3.1 is a note (`UPF0003`), because 6.58 defines only 3.1 [@ieee1801-2018, p. 202]; every command is still classified by 2018. The simulation commands of Clause 9 are ignored with a note (`UPF0139`) and `save_upf` with a note (`UPF0140`); both have no meaning for a reader.

**Revisit when.** A refused construct gets its own step.

## Legacy commands

**Decision.** Most legacy and deprecated commands and options of Annex D [@ieee1801-2018, p. 396] are read and rewritten into the current form that Annex D gives, with a note that names the replacement (`UPF0038`, `UPF0100`). `load_upf_protected` is read as `load_upf`, and `begin_power_model` and `end_power_model` as `define_power_model`, each with a note (`UPF0038`). `add_port_state`, `set_domain_supply_net`, `describe_state_transition` and the deprecated options are read this way. The deprecated `-update_any` of `use_interface_cell` has no replacement in Annex D, so it is kept as written with a note (`UPF0104`).

The power state table is the main exception. `create_pst` [@ieee1801-2018, p. 128] and `add_pst_state` [@ieee1801-2018, p. 91] are kept as their own legacy record (a name, a scope, the supplies and the states) with a note (`UPF0079`), and the writer writes them back as `create_pst` and `add_pst_state`.

**Evidence.** Table D.1 replaces a table state by a power state of a group with a supply expression [@ieee1801-2018, p. 399]. But 6.5.6 f says a supply expression on a group is an error, and 6.5.6 e lets a group logic expression refer only to logic ports, logic nets, interval functions and power states, not to supply nets [@ieee1801-2018, p. 89]. So no current form holds a state table of supplies. Rewriting it would give a file that our own reader rejects when it reads the written file again (`UPF0059`), so the table stays a legacy record.

**Revisit when.** A later edition of the standard gives a current form of the table.

## The writer

**Decision.** `io.write_upf` writes the record as UPF in the current forms of the standard, in the order of the files the commands came from and with rooted names and `set_scope` where the scope changes. The legacy power state table is written as `create_pst` and `add_pst_state` (see above), and a supply state with a minimum or maximum voltage as `add_port_state`, because no current form holds them. A record that no UPF command can express is refused with nothing written (`PWI0016`). The file and line of a command, the implicit supplies of library cells and what the design and its library gave are not written. The writer does not read its file back.

**Evidence.** The standard says the result of reading UPF can be expressed as commands [@ieee1801-2018, p. 58]. Tests read every file of the test corpus, write it and read the result: the record is equal and the text of a second write is the same. A property test does the same for generated records.

**Revisit when.** A command that the record keeps cannot be written in one form; or a flow needs the provenance in the file.

## The grid and the pad ring against the intent

**Decision.** The supply nets of the power grid rules and of the pad rules are checked against the record when there is one. `floorplan.pdn` runs the three grid checks, and `floorplan.pin_rules`, `floorplan.place_pads` and `floorplan.finish_io` check the nets of the pad rules. A net of a rule that the intent does not declare is `FLP0155`, a supply port that no net of the grid carries is `FLP0156`, and a rule that connects its pins to one net in every domain is `FLP0157` when the domains differ in the nets of that use; a net that all domains share passes. A design without a record is not checked.

**Evidence.** The grid and the pad rules know no domains: one rule serves the whole die. Where the domains differ, a single rule would give the supply of one domain to the cells of another, so it is an error until the grid has a rule per domain. The check works on plain data (`SupplyIntent`), so `sc-floorplan` does not depend on the power intent crates.

**Revisit when.** The grid gets a rule per domain.

## Crates

**Decision.** `craft-tclcore` is layer 1 and `sc-upf` is layer 2. `sc-upf` has no database types: the design comes in through `DesignView` and the files through `Files`, both owned by the caller. A narrow crate for the record (`sc-power-intent`, layer 3, codes `PWI`) depends on `craft-db` and `sc-upf` and holds the extension, the view on the design, the hook for the hierarchy steps and the guard. The record is the database extension `power_intent`: the section `power_intent.record` holds a format byte and the canonical encoding of the resolved intent, and a load that finds another byte, trailing data, a name that is not a path or an encoding that does not give the same bytes is `DB0106`. The view of the design is owning, shares the module tables per module and reads a flattened design through the hierarchy record. The read bounds its input: a file must be a regular file of at most 256 MiB and all files of one read at most 1 GiB. `sc-app` only registers `io.read_upf` and `io.write_upf`; the conversion of the record into the supply names for the grid check is in `sc-app` and the check itself in `sc-floorplan`, which has no dependency on the power intent crates.

**Evidence.** The same split as the scan record and the clock tree record: command types in the format crate without a copy in the database. Rule: [crate layering](/design/platform/crate-layering/).


## Extension points

| Extension | Where it hooks in | What it needs |
|---|---|---|
| Connectivity step | Reads the candidate strategies and connections of the record. | Crossing ports per domain pair, driver and receiver supplies, the filters of 5.9.1 l, then precedence and the 5.7.9 error, in parallel per port. |
| Guard per step | The call of the guard at the start of a step. | The step keeps the record valid, then drops its call in the same change. |
| Refinement across reads | A second read on a design with a record. | The identity of 5.10 across reads and the merge with the record (4.9 [@ieee1801-2018, p. 52]). |
| `-model` elements | The refusal `UPF0045`. | The model form resolved through the recorded definitions, also across `uniquify`. |
| Netlist `UPF_` attributes | The refusal `VLG0007`. | The attribute as intent with its rank in 5.7.7. |
| Hierarchical synthesis | Inlining, logic optimisation, unread removal, clock gating and mapping. | The origin scope of each cell, so domain boundaries survive. |
| Power-aware equivalence | `synth.check`. | A proof of functional mode with all domains on. |
| Per-domain grids | The grid and pad ring check (`FLP0157`). | A grid rule per domain. |
