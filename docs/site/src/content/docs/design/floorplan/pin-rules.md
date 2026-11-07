---
title: Pin rules
description: The I/O pin rules stored in the design, the steps that set, place, remove and check pins, and the one interface every pin step uses.
---

## Decision

I/O pins have two kinds of rule. The pin geometry (the layer lists of each edge direction, the boundary, the minimum spacing in tracks and the corner keep-out) holds for every pin; [floorplan init](/design/floorplan/floorplan-init/) describes it and its slot grid. The port rules are what a person decides about single ports. Both are user input: the tools choose no policy, they check that the rules fit together and that the pins meet them, and each error names the rules and the values to change.

```mermaid
flowchart LR
  file["Pin rule file"] -->|"floorplan.pin_rules"| rec["pin_rules record"]
  init["floorplan.init"] -->|"geometry"| rec
  rec --> bind["sc_pins::bind"]
  place["floorplan.place_pin (fixed)"] --> pins["I/O pins"]
  init -->|"pins = even"| pins
  bind --> chk["floorplan.pin_check"]
  pins --> chk
  bind --> asg["floorplan.place_pins (slot assignment)"]
  asg --> pins
```

- **Rule kinds.** An edge interval per port or group (`region`), groups placed together with or without their order (`group`), mirrored pairs (`mirror`), excluded edge intervals (`exclude`) and a layer choice per port or group from the pin layer lists (`layer`). The minimum spacing is `io_min_spacing_tracks` of the geometry. These are the constraint kinds of the reference pin placer [@openroad-ppl]: an edge interval for a list of pins, a group kept together and optionally in order, mirrored pins, excluded intervals and the minimum distance; the names here follow the constructs (edge, interval, group, mirror), not its commands.
- **Meaning.** An interval is closed and measured from the lower-left corner of the pin boundary, along x on the bottom and top edges and along y on the left and right edges. A group is on one edge with no pin of another port between its first and last pin; an ordered group follows its list counter-clockwise (to the right on the bottom edge, up on the right, to the left on the top, down on the left), the direction of the slot numbers. A mirrored pair is on opposite edges at the same position along the edge (bottom and top share x, left and right share y). A port is in at most one rule of each kind (`PIN0010`).
- **Storage.** The `pin_rules` extension (`sc_pins::PinRecord`) holds the geometry and the port rules, ports and layers by name and intervals in DBU, so compaction keeps it valid and a checkpoint keeps it (one section, postcard with a format byte, canonical and validated on load). Patterns are expanded when the rules are set: the record lists ports, not patterns, so a later port does not join a rule silently. A stored rule whose port is gone is `PIN0009` when a step reads it.
- **One interface.** `sc_pins::bind` ties the record to the ports, the layer IDs and the boundary of a design as `Bound`. `Bound::allows(port, slot)` is the test of one pin in one slot (exclusions, interval, layer), `Bound::free_slots` the slots that the exclusions and the fixed pins leave, `Bound::check_region_slots` the slot count of each interval, and `sc_pins::check` checks placed pins. `floorplan.init`, the pin steps and the slot assignment ([I/O pin assignment](/design/floorplan/pin-assignment/)) call these, as will pins that move in global placement; no step computes slots, layers or rule tests itself.
- **Steps.** `floorplan.pin_rules` reads a [pin rule file](/formats/pin-rules/) and replaces the stored rules (and the geometry when the file has a `geometry` table). `floorplan.place_pin` puts one pin at a point on an edge of the boundary, on a routing layer, with a shape (`size_um`, or without it the layer width and the depth that meets the area of the layer with the note `PIN0020`; a `size_um` below the area is `PIN0043`, never lengthened), status `Fixed`; it replaces the pins the port had. `floorplan.remove_pins` removes the pins that are not fixed (`status = "placed"`) or all of them. `floorplan.pin_check` checks the pins (below). `floorplan.init` with `pins = "none"` places no pin and stores the geometry; with `pins = "even"` it spreads the pins evenly; without `pins` it does the same and says so with the note `PIN0036`.
- **Fixed pins.** A pin with status `Fixed`, from `floorplan.place_pin` or a DEF `PINS` entry with `FIXED`, keeps its place: `floorplan.init` does not count it as an existing floorplan (`FLP0004` is for the other pins), gives its port no new pin, and leaves the slots of its layer and edge closer than the minimum spacing; `floorplan.remove_pins status = "placed"` keeps it.
- **The even spread and the rules.** `floorplan.init` with `pins = "even"` uses the slots that the excluded intervals and the fixed pins leave, in the even spread (with neither, the spread over every slot). It does not follow the rules of single ports, which need an assignment; with such rules in the design it is `PIN0017`, and the levers are `pins = "none"` with `floorplan.place_pin`, or removing the rules.
- **Consistency at set time.** `floorplan.pin_rules` checks the values (`PIN0011`), the references (`PIN0009`, `PIN0012`, `PIN0013`, `PIN0015`) and the rules against each other (`PIN0014`): an interval that the exclusions cover, an interval on an edge with none of the port's layers, a group whose members are in intervals of different edges, a mirrored pair in one group or in intervals that are not on opposite edges. With a die and the geometry, each interval must hold as many slots as ports on the layers its ports may use, outside the exclusions (`PIN0016`). These are necessary conditions, not a proof that a placement exists; `floorplan.place_pins` reports what it cannot place (`PIN0038`).
- **Check.** `floorplan.pin_check` reports each kind of violation with its own code: a port without a pin (`PIN0022`), off the edges or on a corner (`PIN0023`), a layer not in the list of its edge (`PIN0024`), off the tracks of its layer (`PIN0025`), two pins of one layer closer than the spacing (`PIN0026`, the spacing in tracks times the step of the first track pattern of the layer), inside the corner keep-out (`PIN0027`), outside its interval (`PIN0028`), inside an exclusion (`PIN0029`), a group not together (`PIN0030`) or out of order (`PIN0031`), a pair not mirrored (`PIN0032`) a pin off its layer rule (`PIN0033`) and a pin shape below the area of its layer (`PIN0042`). Groups and pairs compare the members with a pin on an edge; a member without one is `PIN0022` or `PIN0023` only, so a partial manual placement is checked as far as it goes. `require = "clean"` gives one error per kind with the count and the first ten findings; `require = "report"` one note `PIN0034` with the counts.
- **Parallel work.** The check classifies the pins in parallel, sorts the pins of each edge and layer for the spacing (a stable parallel sort) and checks the groups and pairs in parallel; the findings of each kind are in pin order (groups and pairs in rule order) at any thread count. The free slots are tested in parallel over the slot grid, the slot count of each interval per interval, and port patterns are matched in parallel over the ports. The serial parts are the collection of the findings, which is the size of the output, and the per-port rule table of `Bound`, which is the size of the ports that every pin step visits anyway. Peak memory is the pins, the slot list and the findings.

No maintained Rust crate holds I/O pin constraints or checks them (searched crates.io for pin placement, I/O constraints and pin assignment); the file reader is `toml` with `serde`, already dependencies of the workspace, and the record uses `postcard` as the `pdn` record does.

## Provenance of the choices

| Choice | Source |
|---|---|
| Rule kinds: edge interval per pin list, group with optional order, mirrored pins, excluded intervals, minimum distance, a pin placed by hand fixed | The user guide of the reference pin placer [@openroad-ppl] |
| Layer rule per port or group from the pin layer lists | Our rule: the reference places pins on its layer lists; the subset per port is a user choice |
| Intervals from the lower-left corner of the boundary, closed | Our convention |
| Group order counter-clockwise | Our convention, the direction of the slot numbers (see floorplan init) |
| Mirrored pairs at the same position along opposite edges | Our reading of the reference's symmetric pins |
| Patterns expanded at set time, ports and layers by name in the record | Our convention, so compaction keeps the record and a later port does not join a rule |
| Shape of a hand-placed pin without `size_um`: the layer width and the depth that meets the area | The shape of `floorplan.init`, from the reference [@openroad-ppl-code], noted with `PIN0020` |
| A `size_um` below the area of the layer is an error | Our rule: a size the user states is not changed silently; the reference stops with an error at a pin below the area [@openroad-ppl-code] |
| Groups and pairs checked over the members with pins | Our convention, so a partial placement is checked |

## Evidence

- Tests in `sc-pins` (`file/tests.rs`, `ports/tests.rs`, `check/tests.rs`, `record.rs`) on a 100 by 100 die with one vertical and one horizontal layer list: each rule kind is read and stored; each code from `PIN0008` to `PIN0016` and from `PIN0022` to `PIN0034` has a test that raises it and checks its message; a placement that meets every rule is clean and each violation is found alone; the report is the same at 1 and 4 threads; the record round-trips through its bytes and an invalid record is refused.
- Tests in `sc-floorplan` (`init/pin_tests.rs`): `pins = "none"` places nothing and stores the settled geometry; a fixed pin stays and holds its slot (hand values of the spread over the 19 free slots); a pin that is not fixed is still `FLP0004`; the even spread leaves an excluded edge empty; port rules with the even spread are `PIN0017`, and a stored rule whose port is gone `PIN0009`.
- Tests in `sc-app` (`floorplan/pins/tests.rs`) on the flat sky130 netlist: the pins of `floorplan.init` pass `floorplan.pin_check` with no violation; rules, three fixed pins, the order check, an interval violation, a checkpoint round trip of the record, `remove_pins` with `placed` and `all`; rules before the floorplan; each error of `floorplan.place_pin` and `floorplan.pin_rules` leaves the epoch.
- Mutations checked, each fails a test. Check: the interval, the exclusion, the layer rule, the track, the corner keep-out or the spacing ignored, the spacing compared with `<=`, a pin between group members or a member on another edge ignored, the order not reversed on the top and left edges, the position or the edges of a mirrored pair ignored. Rules: `allows` without the interval or the layer, `free_slots` without the exclusions or the fixed pins, each of the five contradictions ignored, a port in two rules of one kind accepted, the matches of a pattern reversed, a stored record not validated. `init`: fixed pins counted as an existing floorplan, their ports placed again, `pins = "none"` placing pins, the even spread with port rules accepted. Commands: the geometry not stored by `floorplan.init`, the extension not registered for checkpoints, `floorplan.place_pin` placing `Placed`, `floorplan.remove_pins status = "placed"` removing fixed pins.

## Revisit when

- A design needs rules this model lacks (pins of one group on two edges, a spacing per group).
- A design needs pins inside the die (bump or top-layer pins), which the reference handles with a pattern of pin positions.
- A rule file format of another tool must be read: it becomes a reader with its own coverage, not a change of this format.
