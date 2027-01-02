# craft-rcmodel

The interconnect model file and its reference rule: types (`content`), reader, checks, writer, and the answers (`rule`). Layer 0.

- **Other tools share these files.** So this crate depends on none of them: no diagnostics, paths or
  names of a user, only `serde`, `serde_json` and `sha2`. A user turns `Fault` into its own diagnostics.
- The format is the page of the format. A change of one is a change of the other.
- `check` holds what has to be true between the parts of a file. The reader and the writer both call it, so
  the reader takes what the writer writes.
- `words` has each fixed word of the format once, for both directions.
- The writer is canonical, and `tests/data/made-up.json` comes back byte for byte. A second reader in
  another language, which follows the page and not this code, gives the same answers on that file. Do not change it to fit the code.
- The reader never panics on file content, takes no memory by a count that it read, and keeps to `Limits`.
  It finds all faults of a file and not only the first.
- A record that breaks the format is left out with a note. Anything else that is wrong refuses the file.
- `rule` follows the page of the rule step by step: `sort` tells by its shapes what a record is for,
  `load` makes what depends on the file, `prepared` what depends on a wire, `metal` the share of a second
  layer. `strips` has the union of rectangles and the walk across it, for any law of how far metal acts. A
  change of an answer is a change of the page, of the made-up answers, and of the rule's number once it is released.
- Nothing missing is zero: a number that the file does not give is a `Lack` with its kind.
- No allocation for a question. Measure with `cargo bench -p craft-rcmodel`.
- One meaning for each code. A code carries its severity.
- No values of a real technology: tests use made-up numbers.
