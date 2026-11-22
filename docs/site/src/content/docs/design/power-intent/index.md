---
title: Power intent
description: UPF as the one source of power intent, the sandboxed reader, the candidates kept for the connectivity step, the guard and the extension points.
---

## Overview

Power intent says which parts of a design run on which supply, how supplies switch, and what protects the signals between them. We read it from UPF, IEEE Std 1801-2018 [@ieee1801-2018], and keep it as one record that every multi-voltage step reads. This page records the decisions behind the reader (`sc-upf`), the interpreter it runs on (`sc-tclcore`) and the checks around them. The file formats are on the [UPF reference](/formats/upf/). [How power intent works](/design/power-intent/how-power-intent-works/) explains the ideas from the first one up.

```mermaid
flowchart TD
  files["UPF files"] --> tcl["Sandboxed Tcl (sc-tclcore)"]
  tcl --> model["Model of commands: file, line, scope (sc-upf)"]
  view["Design view: scopes, objects, supply pins"] --> tcl
  lib["Compiled library: supply pins"] --> view
  model --> record["Power intent record (extension)"]
  record --> guard["Guard on every step"]
  record --> conn["Connectivity step"]
  record --> wr["UPF writer"]
  record --> grid["Grid and pad ring check"]
```

<!-- TODO(Task 7): check the record, the design view on the database and the second-read refusal against the code -->
<!-- TODO(Task 8): check the guard against the code -->
<!-- TODO(Task 9): check the writer and the grid and pad ring check against the code -->

## UPF is the one source of power intent

**Decision.** The power intent of a design is a UPF file, read, checked and kept. The power grid and the pad ring rules name supply nets that the UPF declares. We keep no power intent format of our own and no knob that restates UPF.

**Evidence.** The standard says that the result of reading UPF "can be expressed as a series of UPF commands" [@ieee1801-2018, p. 58], so one record can hold what the flow needs and a writer can hand it on. The grid and the pad rules know no domains; growing them into multi-voltage would mean a second format kept equal to the standard.

**Revisit when.** A step needs intent that UPF cannot hold.

## UPF runs as Tcl in a sandbox

**Decision.** A UPF file is a Tcl script. The reader runs it in the interpreter that flow scripts use, with every UPF command registered as a Tcl command that records into a model. The interpreter setup lives in the crate `sc-tclcore` (layer 1: the interpreter, its limits, typed errors and the table of Tcl commands), so `sc-upf` can use it without the application layers. `sc-tcl` keeps the binding to flow scripts. The SDC reader keeps its own subset evaluator.

- **No host services.** Files, processes, the clock, the environment, the event loop, channels and `source` are refused by name. `env` starts empty and the sandbox has no `info script`. A UPF file loads another file only with `load_upf`, through a resolver that the caller gives, relative to the loading file and under the folders the caller allows.
- **Limits.** Nesting of commands, the size of values, the stack of the interpreter thread and the nesting of `load_upf` (32 files) are bounded. A limit is a typed error with its own code.
- **One command at a time.** The reader splits a file into top-level Tcl commands (newline or semicolon outside braces, quotes and brackets) and evaluates them in turn, so every record has the file and the line of its top-level command. A command inside a procedure or a loop carries the line of the top-level command that ran it, because the interpreter keeps no line numbers.
- **Atomic commands.** A command checks everything, then records. A UPF error is a Tcl error that a file may catch, and a command "may partially complete" [@ieee1801-2018, p. 80]. We keep a caught error: the read still fails, so intent that a file stepped over is never dropped. Only errors raised by our commands count as typed; an `error` or `throw` of the script is a plain Tcl error.
- **No model on failure.** A failing read gives no model. A failing `load_upf -scope` restores the scope, the design top instance and the design top module.

**Evidence.** The standard asks for a full Tcl: "Compliant processors reading UPF files use full Tcl interpreters" [@ieee1801-2018, p. 58]. Real files use variables, `foreach`, `proc` and `expr`. Two other ways were rejected. A parser of commands without evaluation cannot read files that loop or use variables. A real Tcl through a C binding brings a C dependency, host services to lock down and a second Tcl in the repository. The interpreter and its pin are described on [flow scripts](/design/platform/flow-scripts/). Each Tcl command that the sandbox does not run is an error row of the table with the reason, and a test checks the table against the command table of the interpreter.

Gaps of the interpreter are fail-safe: a missing command is an error with its code, never a wrong result. The commands `format`, `lsearch`, `lsort`, `regexp`, `regsub`, `scan`, `lset`, `namespace` and `variable` are not in it. `load_upf -hide_globals` needs a namespace that hides the variables and the procedures of the caller, so it is an error (`UPF0073`): hiding the variables only would be a wrong result [@ieee1801-2018, p. 145].

**Revisit when.** Real UPF files need a missing command (it is added to the interpreter with a row and a test), or the SDC reader moves onto `sc-tclcore`.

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

<!-- TODO(Task 4 fix): add the measure of the element-list operations on a huge list after the sorted/linear change -->

**Revisit when.** A design view cannot give sorted per-scope tables at the size of the target designs, or a flow reads UPF more than once per design (the index is per read).

## Names are hierarchy paths

**Decision.** A name is a hierarchical path (`HierPath`) with the UPF name form (rooted or relative to the scope) and, for a supply, a handle (`<name>.<function>`). The record never keeps text joined with `/`. A bit of a bus is a bit of a name, not part of its text.

**Evidence.** The name rules of the standard are in 5.3.3 [@ieee1801-2018, p. 61]. The rest of the database names hierarchy the same way (see [hierarchy record](/design/platform/hierarchy-record/)), so a name can follow `uniquify` and `flatten` through the recorded hierarchy.

<!-- TODO(Task 7): check the hooks for uniquify and flatten and the PWI codes against the code -->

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

<!-- TODO(batch fix of Task 7a): an attribute on a `timescale line is skipped by the scanner; check that the scanner sees it before this page says every attribute is seen -->

**Revisit when.** Reading `UPF_` attributes of a netlist gets its own step; the attribute then becomes intent with the rank 5.7.7 gives it.

## The guard

**Decision.** A step that is not domain-aware cannot keep a power intent record valid. One predicate, called by every step that adds, moves or removes cells or nets, passes when there is no record, or when the record names nothing below the top-level ports and has one power domain. Otherwise the step refuses with a code that names the step and the domains. A design without UPF keeps its behaviour exactly, with no record and no made-up default domain.

**Evidence.** Buffering, clock tree synthesis, optimisation, tap and fill, placement and synthesis create, move or remove cells with no domain rule, and the scope of a new cell comes from its name prefix, so it could land in the wrong domain. A refusal costs a flow that cannot yet run; a silent step costs a wrong chip. With a multi-domain record the flow can read, check, report and write the intent, and the steps that are not domain-aware cannot run.

<!-- TODO(Task 8): check the predicate, the code, the flag of the command meta and the list of steps that keep the record valid against the code -->

**Revisit when.** A step becomes domain-aware (it drops its call of the guard in the same change), every step is domain-aware, or a step needs a finer rule than "one domain, nothing below the top".

## Refusals

**Decision.** Each of these is an error with its own code, never a silent drop:

| Refused | Code | Reason |
|---|---|---|
| A command that is not a UPF 1801-2018 command | `UPF0001` | A tool-specific command and an unknown command cannot be told apart without a list of other tools, so there is one code. |
| `set_isolation_control`, `set_retention_control`, `map_isolation_cell`, `map_level_shifter_cell` | `UPF0002` | Commands of earlier versions that the 2018 text does not define. |
| `-model`, `-models` and `-lib` | `UPF0045` | They need the model form resolved through the recorded definitions. |
| `load_upf -hide_globals` | `UPF0073` | See the interpreter above. |
| A second `io.read_upf` on a design that has a record | `PWI` code | Refinement across reads is an extension point. |
| A `UPF_` attribute in a netlist | `VLG0007` | See above. |

A `upf_version` other than 3.1 is a note (`UPF0003`), because 6.58 defines only 3.1 [@ieee1801-2018, p. 202]; every command is still classified by 2018. The commands that the reader does not read are error rows with `UPF0009`, one per command and option, so a file never loses one silently.

<!-- TODO(Task 6b, 7): check the list of commands read and the PWI code of the second read against the code -->

**Revisit when.** A refused construct gets its own step.

## Legacy commands

**Decision.** Most legacy and deprecated commands and options of Annex D [@ieee1801-2018, p. 396] are read and rewritten into the current form that Annex D gives, with a note that names the replacement (`UPF0038`, `UPF0100`). `load_upf_protected`, `begin_power_model` and `end_power_model` are not read (`UPF0009`). `add_port_state`, `set_domain_supply_net`, `describe_state_transition` and the deprecated options are read this way. The deprecated `-update_any` of `use_interface_cell` has no replacement in Annex D, so it is kept as written with a note (`UPF0104`).

The power state table is the exception. `create_pst` [@ieee1801-2018, p. 128] and `add_pst_state` [@ieee1801-2018, p. 91] are kept as their own legacy record (a name, a scope, the supplies and the states) with a note (`UPF0079`), and the writer writes them back as `create_pst` and `add_pst_state`.

**Evidence.** Table D.1 replaces a table state by a power state of a group with a supply expression [@ieee1801-2018, p. 399]. But 6.5.6 f says a supply expression on a group is an error, and 6.5.6 e lets a group logic expression refer only to logic ports, logic nets, interval functions and power states, not to supply nets [@ieee1801-2018, p. 89]. So no current form holds a state table of supplies. Rewriting it would give a file that our own reader rejects when it reads the written file again (`UPF0059`), so the table stays a legacy record.

**Revisit when.** A later edition of the standard gives a current form of the table.

## Crates

**Decision.** `sc-tclcore` is layer 1 and `sc-upf` is layer 2. `sc-upf` has no database types: the design comes in through `DesignView` and the files through `Files`, both owned by the caller. A narrow crate for the record (`sc-power-intent`) depends on `sc-db` and `sc-upf` and holds the extension, the view on the design and the guard. `sc-app` only registers `io.read_upf` and `io.write_upf`.

**Evidence.** The same split as the scan record and the clock tree record: command types in the format crate without a copy in the database. Rule: [crate layering](/design/platform/crate-layering/).

<!-- TODO(Task 7): check the crate name, its layer and its code range against the code -->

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
| Per-domain grids | The grid and pad ring check. | A grid rule per domain. |

<!-- TODO(Task 9): check the last row against the grid check -->
