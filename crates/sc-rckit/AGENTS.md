# sc-rckit

The interconnect model file in this tool: layer 1, between `sc-rcmodel`, which has the format and the reference rule and knows nothing of this tool, and the crates that ask for wires.

- `corner.rs` reads a file and makes one corner of it ready (`Corner`). Faults of the file become diagnostics in `codes.rs`, one for each code of `sc-rcmodel`; a fault that this tool finds itself has a code from `RCM0301` on.
- `rule.rs` has the rule for the sizes of a design: it is the one place that multiplies by `drawn_scale`, on the way in and on the way out. `Corner::rule` gives no other. A new question of `sc_rcmodel::rule::Rule` gets its function there, and its line in the test that compares the two scales.
- No rule here. What a wire has is what `sc_rcmodel::rule` says; a second way to work out a value is a finding.
- `metals.rs` matches the metals of a design to the layers of the file, by name.
- `expected.rs` and `vias.rs` are the means for the time before a route: how full the tracks are is all that is known. `vias.rs` has the one rule of its own, for two metals of a net over each other, because there are no shapes yet.
- `constructs.rs` and `data/model-inventory.tsv` are the construct table of the format. A key of the format is a row.
- `testing.rs` (feature `testing`) makes files with charges from short formulas for the tests of all users. Its constants are public, so a test works out its value by hand. No values of a real technology.
- A nominal resistance at another temperature is an error unless the caller names the layer. Nothing missing is zero.
