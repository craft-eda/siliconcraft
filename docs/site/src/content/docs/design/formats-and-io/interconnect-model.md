---
title: Interconnect model file
---

## Decision

All data of the wires of a technology comes from one file, with all its corners. Version 1 of the format is on this page. The file says what a process is and what a field solver found. It has no conclusion drawn from that. The [reference rule](/design/formats-and-io/interconnect-rule/) turns it into the capacitance and resistance of a piece of wire.
How a net is cut into such pieces is not part of the format, so two tools can still differ on a net. What this project does there is on the page of the [extraction](/design/timing/extraction/).

The ending of its name is `.fmodel`. No reader goes by it.

A file discloses its process. Who may not give away the process may not give away the file. No file of a real technology is in this repository.

`craft-rcmodel` has the types, the reader, the checks and the writer. It depends on no other crate of this project, so that a tool that makes such files can use its writer alone. Making the patterns needs a field solver and is not part of this project. `craft-rckit` turns faults of a file into diagnostics and makes one corner ready for the commands.

## Keys

Names are any text without control characters, compared byte by byte. Lengths are um, charges fF, resistance ohm, temperature degrees Celsius, permittivity relative. A key marked `?` may be missing; every other one has to be there. *Drawn* means after `drawn_scale`, *silicon* as it is in the end, at half the nominal height of the metal.

**File**

| Key | Value |
|---|---|
| `format`, `version` | `"interconnect-model"`, 1 |
| `name` | The kit, as its owner writes it |
| `drawn_scale` | A tool multiplies all sizes of a design by it first. All lengths here are true lengths. A result for each um times this number is the one for each um of the design |
| `sources` | Name to `title`, `revision`, `licence`, `url?`, `sha256?` |
| `layers`, `vias` | Name to layer, name to via kind. The order of both counts in `solved_for` only |
| `geometry`, `resistance`, `capacitance` | Name to set |
| `corners` | Name to `geometry`, `resistance`, `capacitance`, each the name of a set |
| `left_out` | List of `what` and `why`: what the source has and this file does not |
| `incomplete?` | Only in a file that its builder did not finish: what is missing or too far off, in words. A reader takes the file and warns |
| `notes?` | Anything. No reader acts on it |

**Layer**

| Key | Value |
|---|---|
| `role` | `routing`, `local`, `plate`, `resistor`, `contact`, `other` |
| `direction` | `x`, `y`, `both` |
| `width`, `spacing` | `[smallest, largest]` drawn by rule, `null` for no limit; the smallest drawn spacing |
| `masks?`, `unmasked?` | List of numbers; the mask of a shape without one, else such a shape is an error |
| `stands_for?` | `layer`, and `where`: the name of the marker drawn over the places where this layer replaces that one |
| `aliases?` | Kind of file, such as `lef`, to the name there |

**Via kind**: `lower` (a layer or `"ground"`), `upper`, `sizes` (the drawn cuts as `[x, y]`, or `null` when the owner states none), `aliases?`. Two sizes are the same within 1e-6 um, also with `x` and `y` exchanged.

**Geometry set**

| Key | Value |
|---|---|
| `dielectrics` | From the lowest up: `name`, `bottom`, `top`, `permittivity`. They begin at 0 and leave no space |
| `above` | The permittivity above the last one |
| `metals` | Layer to metal. Without an entry a layer has no height, and only its resistance can be asked |
| `vias?` | Via kind to `bias`: how far the sides of its cuts move outward in silicon. `shorter` is for the two sides across the shorter side of the drawn cut and `longer` for the two across the longer one, each a number or a table with the axes `shorter` and `longer`. Without an entry a cut has its drawn size. It counts for the capacitance only, and resistance goes by the drawn size |

**Metal**, all sizes nominal. Changes are positive outward and upward. Without an optional key the owner states no such thing, and nothing changes.

| Key | Value |
|---|---|
| `bottom`, `thickness` | |
| `slope?` | How far each wall moves outward for each um upward, about half the height. 0 without it |
| `linings?` | From the inside out: `side`, `top`, `rise?`, `permittivity`. They go around the walls and over the top, from `rise` above the nominal bottom of the metal up, and lie on a layer that is a plane too. Widths are those of the metal without them. A `rise` of 0 is the same as none and is not written |
| `damage?` | The changed dielectric beside a wall: `bottom` and `top` between which it is, as far as the metal goes, `permittivity`, and `side`: how far it reaches from the wall of the metal, a table over drawn width and spacing. Linings cover it where both are |
| `bias` | List of steps, each `by_masks`, a table over width and spacing. An empty list says that there is no change |
| `bottom_move?` | Table over drawn width and spacing. The space under a raised bottom is filled with the dielectric that ends at or reaches over the nominal one from below |
| `thickness_change?` | Polynomial, below |
| `line_ends?` | `least_ratio` of the length of the metal over its width, and `by_masks`: a table over `width`, `gap`, and `facing` (the width of the metal ahead) or `length`. `cut_apart?`: by masks, a table over `gap` alone for two ends that one more mask cuts apart. It counts up to its last gap |
| `mask_factor?` | `by_masks`, a table over drawn `spacing`: what the permittivity between two walls is multiplied by |

**By masks**: list of `pairs`, each `[own, other]`, or `"all"`; and `table`. The first entry with the pair counts.

**Table**: a number, or `axes`, `values`, `outside`. An axis has `name`, `sizes` (`drawn`, `silicon`, or `none` for what is no length) and `points`, which strictly increase. In `values` the last axis runs fastest. `outside` is `hold` for the nearest point, or `error`. A table is linear in each axis. An infinite spacing reads as a very large one.

**Polynomial** of `thickness_change`: `ranges`, a list of `up_to` (a width, `null` for the last) and `terms`, each `[c, i, j]` for `c * density^i * width^j`, with powers up to 16. The sum is the change over the nominal thickness. `sizes` of the width and `density` are `drawn` or `silicon`. `density_limits?`: list of `[width, least, most]`, linear between, the nearest outside.
`limits?`: least and largest thickness in um. `window?`: `size` and `step` in um of the squares over which the density is taken.

**Resistance set**

| Key | Value |
|---|---|
| `nominal_temperature` | |
| `wires` | Layer to `square` (ohm) or `resistivity` (ohm um), a number or a table over width, with thickness or spacing; `bias`, a list as above or `"geometry"` for that of the metal; `coefficients?` |
| `vias` | Kind to `cuts`, or to `per_area` in ohm um2; `coefficients?`. `cuts` is a list of `size` and `ohm`, a number or a table over `cover_x`, `cover_y`. `cover?`, needed with a table, says what these are: the length in `x` and `y` that `both` metals, or the `upper` one, have over the cut |

`coefficients`: list of `[size, a, b]` for `1 + a dT + b dT^2`, over the width in silicon or the drawn area, linear between, the nearest outside. Without them only the nominal temperature has a resistance.

**Capacitance set**

| Key | Value |
|---|---|
| `geometry`, `solved_for` | The set it was solved for, and the hash of that, below |
| `by` | The tool and its version |
| `capacitors?` | Name to `lower`, `upper` (layers), `marker` (the name of the marker drawn over it, or `null`), `size` (smallest and largest side of the overlap of the two plates, `null` for no limit), `per_area` in fF/um2, `per_edge?` in fF for each um of the edge of the overlap: numbers, or tables with the axes `shorter` and `longer` |
| `checked` | List of `rule`, `layer`, `patterns`, `mean`, `worst`: how many patterns for `check` a layer has, and the mean and largest size of (total by the rule / solved total - 1) |
| `patterns` | List of records |

**From.** A set, and each dielectric, metal, wire, via kind, capacitor and record in one, may have `from`: a `source` and a `class` (`measured`, `stated`, `derived`, `assumed`), or an object from keys of the entry to such pairs. A number that comes from several has the weakest class.

**Like.** A set may be `like` another one of its kind, which is like none. It then has what that one has, and what it states itself replaces it, each time as a whole: `dielectrics`; `above`; a metal; the `bias` of a via kind; `nominal_temperature`; a wire; a via kind; a capacitor; a record that is the same one ("Same shapes" below). `geometry`, `solved_for`, `by` and `checked` are never taken over. One changed number of a metal repeats that metal.

**Solved for.** SHA-256 over what shapes take from a geometry set and nothing else, so corners that differ in etch share their patterns. It is the text of an object without any space or line feed, before, in or after it, as `{"dielectrics":[{"bottom":0,`. Numbers are as in "Text" below: `3` and not `3.0`, `0.0000025` and not `2.5e-6`, `0` and not `-0`, and as many digits as the double needs, such as `0.30000000000000004`. The object has `dielectrics` (without `name`), `above`, and `metals`: the place of each layer in `layers`, from 1, as a text and in that order, to `bottom`, `thickness`, `slope?`, `linings?`, both of which are there when the file states them, a 0 or an empty list too,
as in a geometry set, each with `side`, `top`, `rise?` and `permittivity` in that order, and `damage?` with `bottom`, `top`, `permittivity` and `least`, the smallest value of its table and no less than 0. When the set has `vias`, a key `vias` follows: the place of each of these kinds in the `vias` of the file, from 1, to its `shorter` and `longer`. The text is of the geometry set that a capacitance set names. Three sets have to give the hash in `solved_for`: the geometry of the corner, the geometry that its capacitance set names, and, when that set is `like` another capacitance set, the geometry that the other one names. Else the corner has no capacitance, and the reader says why.

## Records

A wire between two neighbours, with crossing wires and wires on the layer above those, which move by `shift`. In the layout of a file, but for its indent there:

```json
{
 "pattern": "two beside, wires of m5 along, crossed by m4",
 "use": "fit",
 "shapes": [
  {"group": "own", "layer": "m3", "x": [{"um": -0.04}, {"um": 0.04}], "y": ["endless", "endless"]},
  {"group": "right", "layer": "m3", "x": [{"um": 0.04, "g": 1}, {"um": 0.12, "g": 1}], "y": ["endless", "endless"]},
  {"group": "left", "layer": "m3", "x": [{"um": -0.12, "g": -1}, {"um": -0.04, "g": -1}], "y": ["endless", "endless"]},
  {
   "group": "cross",
   "layer": "m4",
   "x": ["endless", "endless"],
   "y": [{"um": -0.05}, {"um": 0.05}],
   "repeat": {"along": "y", "step": {"um": 1}, "times": ["endless", "endless"]}},
  {
   "group": "row",
   "layer": "m5",
   "x": [{"shift": 1, "um": -0.05}, {"shift": 1, "um": 0.05}],
   "y": ["endless", "endless"],
   "repeat": {"along": "x", "step": {"um": 2}, "times": ["endless", "endless"]}},
  {"group": "below", "layer": "m1", "x": ["endless", "endless"], "y": ["endless", "endless"]}],
 "box": {"x": [{"um": -8}, {"um": 8}], "z": [{"um": 0}, {"um": 9}], "sides": {"x": "mirror", "top": "open", "bottom": "ground"}},
 "per": "um",
 "axes": [{"sets": ["g"], "points": [[0.1], [0.5]]}, {"sets": ["shift"], "points": [[0], [0.5], [1]]}],
 "charge": {
  "row": [0.01181443, 0.00937653, 0.006938632,
   0.0165205, 0.01270808, 0.008895655],
  "cross": [0.008941802, 0.008941802, 0.008941802,
   0.01139432, 0.01139432, 0.01139432],
  "right": [0.07775207, 0.07775207, 0.07775207,
   0.008704, 0.008704, 0.008704],
  "left": [0.07775207, 0.07775207, 0.07775207,
   0.008704, 0.008704, 0.008704],
  "below": [0.030624, 0.030624, 0.030624,
   0.03698743, 0.03698743, 0.03698743],
  "ground": [0, 0, 0,
   0, 0, 0]},
 "asked": 0.002,
 "reached": 0.002}
```

Squares of floating metal between two wires:

```json
{
 "pattern": "one beside, squares of fill between",
 "use": "fit",
 "shapes": [
  {"group": "own", "layer": "m3", "x": [{"um": -0.1}, {"um": 0.1}], "y": ["endless", "endless"]},
  {"group": "right", "layer": "m3", "x": [{"um": 0.1, "e": 2, "f": 1}, {"um": 0.3, "e": 2, "f": 1}], "y": ["endless", "endless"]},
  {
   "group": "fill",
   "layer": "m3",
   "floating": true,
   "x": [{"um": 0.1, "e": 1}, {"um": 0.1, "e": 1, "f": 1}],
   "y": [{"f": -0.5}, {"f": 0.5}],
   "repeat": {"along": "y", "step": {"f": 1, "a": 1}, "times": ["endless", "endless"]}}],
 "box": {"x": [{"um": -8}, {"um": 8}], "z": [{"um": 0}, {"um": 9}], "sides": {"x": "mirror", "top": "open", "bottom": "ground"}},
 "per": "um",
 "axes": [{"sets": ["f"], "points": [[0.2], [0.4]]}, {"sets": ["a"], "points": [[0.2], [0.8]]}],
 "fixed": {"e": 0.2},
 "charge": {
  "right": [0.03, 0.02,
   0.025, 0.018],
  "ground": [0.05, 0.054,
   0.046, 0.05]},
 "potential": {
  "fill": [0.44, 0.43,
   0.45, 0.44]},
 "asked": 0.002,
 "reached": 0.002}
```

| Key | Value |
|---|---|
| `from?` | As for a set |
| `pattern` | A name for messages. No reader acts on it |
| `use` | `fit`, or `check` for a pattern that no rule may take numbers from |
| `shapes` | List, below |
| `box` | What was solved: a range for `x`, `y`, `z`, and `sides`, where each of `x`, `y`, `top`, `bottom` is `mirror`, `open` or `ground`. An axis without a range is one along which every shape is endless or repeats; then the box is one period, or the shortest common one when steps differ |
| `per` | `um`: the mean over the length along the wire. `box`: all in the box |
| `axes?` | List of `sets`, names of parameters, and `points`, each a list with a value for each of them. With one parameter the values strictly increase; with several no point is there twice. Without axes there is one value |
| `fixed?` | Parameter to value, the same everywhere. Every parameter is set once |
| `drawn` | Only for `check`, and needed there: the question that the pattern answers. `width`, `spacing` and `masks` (both as `[left, right]`, `null` for nothing there), `mask`, `density?`. The planes are those of the shapes |
| `charge` | Group to values, positive for the sign opposite to `own`. The total is the sum over the groups |
| `potential?` | Group of floating metal to values between 0 and 1, when all its shapes have the same. Where there is no result it is `null` |
| `missing?` | List of `at`, an index for each axis from 0, and `why` (`not converged`, `no room`, `no metal`). All groups have `null` there |
| `asked`, `reached` | Tolerance over the total: one number; `reached` may be a list with one for each point, `null` where there is no result |

**Shape**

| Key | Value |
|---|---|
| `group` | The conductor. `own` has 1 V and no entry in `charge`; the others have 0. `own_rest` has 1 V too: the part of the wire that is not measured, also without an entry. `ground` is the substrate at height 0; no shape has this group, and its charge is always there |
| `layer` or `via` | Gives height, slope, linings and dielectrics, all nominal, and the smallest damage. A cut fills the height between its two metals. Nothing in a record comes from a table over drawn sizes |
| `x`, `y` | The two sides, each `"endless"` or a sum: an object from parameter to factor, where `um` stands for 1. So `{"w": 0.5, "g": 1}` is `w/2 + g` |
| `z?` | Bottom and top, as sums, in place of those of the layer. `x` and `y` still hold at half the nominal height of the layer |
| `slope?`, `linings?`, `damage?` | In place of those of the layer. `damage` is a sum, or two when the walls differ, the lower `x` or `y` first |
| `repeat?` | `along` (`x` or `y`), `step` (a sum, larger than the shape is along it), `times` (how often before and after, or `"endless"` twice) |
| `floating?` | `true`: the shape, and each of its repeats, has a total charge of 0 by itself. Two that touch are one. No entry in `charge` |
| `permittivity` | In place of `group` and `layer`, with `z`: a dielectric. `x` and `y` hold at half of its own height, and it may have a `slope`. A later one covers an earlier one, and metal covers all |
| `times` | In place of `group`, with `layer`: a sum. All permittivity over the height of the layer, linings and damage too, is multiplied by it. Sides that are walls follow their slope |

Shapes of one group that touch are one conductor without a wall. Shapes of two groups never touch, but for `own` and `own_rest`, which are one conductor.

**Same shapes.** Groups and parameters are renamed by where they stand, so names in a record never matter; the two sides of a shape are compared as numbers at each point, within 1e-6 um; `x` and `y` may be exchanged, and each may be mirrored at 0. A record that is moved to another place is another one, so a writer puts the middle of `own` at 0 across it and its begin, when it has one, at 0 along it. The box does not count, with one exception: a wire that begins at a wall of the box and ends inside it is another one in a box that is twice as long as the wire than in any other. Two records of a set with the same `per` and the same shapes at the same points are an error.

## What a reader does

- An unknown or a missing key in a record, at any depth, makes that record unusable, and this is reported. So does a list that is not as long as the axes say, and a value below 0 by more than `reached` times the total. Anywhere else, outside `notes`, an unknown key is an error that names it, and so is a missing one.
- Every `resistivity`, `square`, `ohm` and `per_area` is above 0, and `per_edge` is not below it. Else the file is wrong.
- The `layer` of a shape has a metal in the geometry set that is named by the capacitance set with the record, and so have the two layers of its `via`, but for the ground. Else the file is wrong.
- **Nothing missing is zero.** What the file does not have gives no answer, with a reason, and takes away only the answers that need it.
- With one corner a reader takes it. With more it asks, and lists them.
- A result names the file with its hash, the corner, the rule, and the steps for extraction. A tool uses the newest rule in `checked` and another one only when the user asks. A released rule never changes.

## Text

- **JSON** as in RFC 8259, UTF-8, no byte order mark. No key twice. In texts only `"`, `\` and control characters are escaped, the last ones as `\u00` and two small hexadecimal digits.
- **Numbers**: the shortest digits that give the same double, with no exponent, no `-0`, and nothing after the point that is not needed: `1`, not `1.0`. A solved value has at most seven digits. A number that is not finite is an error.
- **Layout**: a list with a value for each point has each run of the last axis on a line of its own, when there is more than one run. Any other object or list is on one line, with one space after each comma and colon, when nothing in it has to be broken and the line with its indent and key, without a comma behind it, has at most 160 characters. Else each entry is on a line of its own, one space further in than
  the line with the opening bracket. The closing bracket follows the last entry. In a list of values the first run stays on the line of the key. The file ends with a line feed.
- **Order**: keys as on this page; names as the builder gives them; records in any order. A reader does not check layout, order or the form of numbers. A writer's own test does.
- **Limits**. What a file has more of than this is an error (`RCM0102`), and a reader finds it before it takes memory or time for it. A product of sizes that the file chooses never decides how long a reader works.
  - The file: 1 GiB, depth 16 with the outer object as 1, texts 4096 bytes, 40 million numbers and `null`. In memory a file of sky130 takes about 300 bytes for each number, most of it for the shapes of its patterns and their names, so one with as many numbers as it may have takes about 12 GB.
  - A record: 4 axes, 1000 points of all its axes together, 16 parameters, 256 shapes.
  - All records: 100 million terms. A term is an entry of a sum, a lining, or a shape itself, and each counts at every point of its record.
  - 256 layers, kinds of vias, sources, and corners each; 64 sets of geometry, of resistance, and of capacitance each; 16 masks of a layer; 500,000 numbers in the tables of a geometry set.
  - A corner, when its rule is made: 1000 points of all records for one use, 1000 records for cuts, 10 million comparisons of two shapes beside cuts, and 1 million places. The places of a use are those of the grid over all sizes that its points have, as one axis can set several sizes at once. The plain wires with neighbours have the grid of their gaps and the widths of those without, which can be in another record, when that is larger. A row on a second layer also counts the wires on one side over which its spread is summed, each as 10 places: those within 14 heights of that layer and half of its smallest drawn width, whatever charge the row has.
  - The largest of the open kits has 56 points of a use, 4 parameters, 8 kinds of vias, 520,000 terms and 15,000 places.
- The hash of a file is SHA-256 and is kept outside it.

## Evidence

- `crates/craft-rcmodel/tests/data/made-up.json` is a small file with all parts of the format, in made-up numbers. The writer gives it back byte for byte.
- The reader, the writer and the checks share one list of keys. Changed and cut files are property tests, and `cargo xtask fuzz rcmodel` looks further: the reader never panics, and an accepted file that is written and read again is the same.
- Each key is a row in `craft_rckit::CONSTRUCTS`, compared with an inventory by `cargo xtask coverage`.

The reader is a tree of `serde_json` values with a visitor of its own: that library keeps the last of two equal keys, and the format has an error for them. Lists of numbers are kept apart from the tree, which takes less than half of its memory.

## What would change it

A quantity of a process that a rule needs and that has no key here. A new key needs a new version, because a reader refuses what it does not know.
