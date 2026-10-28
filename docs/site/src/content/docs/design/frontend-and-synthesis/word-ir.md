---
title: Word IR
---

## Decision

The Word IR is the word-level circuit of synthesis (`sc_word::WordIr`). It has modules, ops and values. A value is one result of an op and has a fixed width of 1 to `MAX_WIDTH` (2^24) bits. Hierarchy is kept: an `inst` op instantiates another module. There is no memory op, no 4-state value and no inout port.

**Structure.** `WModuleId`, `OpId`, `ValueId` and `StrId` are row indexes. IDs are allocated in creation order and never reused. A killed op keeps its row and its values. Operands live in one pool (`args.value`) and each op holds a `[start, count]` range of it, so an edit of one operand changes one entry. Results are consecutive `ValueId`s: an op with three results (an `inst` of a module with three outputs) gets three IDs in a row, all above the values of earlier ops. Ports are numbered per direction in creation order and are never killed (`WRD0004` in the builder, `WRD0120` in the verifier), so the numbering has no gaps: input `i` is operand `i` of an `inst` and output `j` is its result `j`. An operand must be a value of the same module as its op (`WRD0103`). An `inst` takes the callee inputs in port order and returns the callee outputs in port order.

**Library modules.** A library module stands for a cell of a library: it has ports and no body, and its name is the name of the cell. `add_library_module` makes one. It holds `input` ops and driverless outputs (`OpSpec::LibraryOutput`), and no other op: a body op is `WRD0118`, which the verifier also reports for a loaded or parsed value. A driverless output is an `output` op with one result that gives the width of the port. Its operands are the inputs of the module that reach it through combinational logic of the cell, each once and in input order, and none for an output that is registered; the form of an output that does not fit the kind of its module (a driverless output in an ordinary module, a driven one in a library module, or an operand that is not an input or is out of order) is `WRD0119`, in the builder and in the verifier. An `inst` may call a library module like any module: arguments follow its inputs and results follow its outputs. The cycle check uses the operands of the outputs as the paths through the cell, so a registered cell breaks a loop and a combinational one does not. A library module is not an ordinary module with an empty body: it is marked (`modules.library`), so the text form, the checkpoint and `content_eq` tell them apart.

**Ops.** Op codes are pinned, not taken from enum order. Names are `word.<op>`.

| Code | Op | Operands | Result | Attribute |
|---|---|---|---|---|
| 1 | `input` | none | `iW` | name, port index |
| 2 | `output` | `x` | none | name, port index |
| 3 | `const` | none | `iW` | pool start, word count |
| 4 | `dontcare` | none | `iW` | none |
| 10 | `add` | 2 or more, all `iW` | `iW` | none |
| 11 to 16 | `sub`, `mul`, `divu`, `divs`, `modu`, `mods` | exactly 2, `iW` | `iW` | none |
| 17 | `neg` | `iW` | `iW` | none |
| 20 to 22 | `and`, `or`, `xor` | 2 or more, all `iW` | `iW` | none |
| 23 | `not` | `iW` | `iW` | none |
| 24 to 26 | `and_r`, `or_r`, `xor_r` | `iW` | `i1` | none |
| 30 | `icmp` | `a, b: iW` | `i1` | predicate 0 to 9: `eq ne ult ule ugt uge slt sle sgt sge` |
| 40 to 42 | `shl`, `shru`, `shrs` | `a, b: iW` | `iW` | none |
| 50 | `slice` | `iW` | `iR`, `low + R <= W` | `low` |
| 51 | `concat` | 2 or more, first is most significant | sum of widths | none |
| 52 | `replicate` | `iW` | `i(W*N)`, `N >= 1` | `N` |
| 53, 54 | `zext`, `sext` | `iW` | `iR`, `R > W` | none |
| 60 | `mux` | `sel: i1, t, f: iW` | `iW` | none |
| 61 | `onehot_mux` | `sel: iN, d0..d(N-1): iW`, `N >= 2` | `iW` | none |
| 70 | `tristate` | `en: i1, data: iW` | `iW` | none |
| 80 | `reg` | `clk: i1, d: iW`, then `en: i1` if flagged, then `rst: i1, rst_value: iW` if flagged | `iW` | flags |
| 81 | `latch` | `en: i1, d: iW` | `iW` | none |
| 82 | `clock_gate` | `clk, en, te: i1` | `i1` | none |
| 90 | `inst` | callee inputs in port order | callee outputs in port order | callee module, instance name |

The `reg` flags are bit 0 enable, bit 1 reset, bit 2 asynchronous reset. Bit 2 without bit 1, or any bit above 2, is `WRD0109`. The reset value of an asynchronous reset must be the result of a `const` op (`WRD0109`); a synchronous reset value may be any value of the data width.

**Semantics.** They follow the CIRCT `comb` and `seq` ops, except where stated here.

- Results wrap to the result width.
- `divu`, `divs`, `modu` and `mods` by zero give `dontcare`. `divs` truncates toward zero. `mods` takes the sign of the dividend. `divs` of the most negative value by -1 wraps.
- Shift amounts are unsigned. An amount at or above the width gives 0 for `shl` and `shru`, and the sign fill for `shrs`.
- `mux` picks `t` when `sel` is 1.
- `onehot_mux` gives `d_i` when exactly one bit `i` of `sel` is set. With zero, or two or more, bits set the value is a don't-care. Lowering uses the AND-OR value: the OR of `d_i` over the set bits `sel[i]`.
- `dontcare` may take any value. Lowering picks the lowest-cost value, ties to 0.
- `tristate` is `en ? data : dontcare` inside a module and a high-impedance driver at an output port. A value has one driver; how the frontend merges several RTL drivers of a net into one `tristate`, and how a module exports the enable of a tri-state output as the extra output port `<port>#en` so that instances can be merged, is on the RTL lowering page. That port is an ordinary output: it follows the declared outputs, and the operands of an `inst` are unchanged.
- `reg` is rising-edge. Reset has priority over enable. A falling edge or an active-low control is a `not` on the operand. A register with no reset has an unknown initial value.
- `latch` is transparent while `en` is 1.
- `clock_gate` is `clk & latch(en | te)`, with the latch transparent while `clk` is 0. `te` is required: tie it to `const 0`.

**Builder.** `WordIr::add_op` checks the local rules of the table and fails without a change: `WRD0003` on a golden value (every edit method refuses a frozen copy), `WRD0103` for a missing or dead module, callee or operand, or an operand of another module, `WRD0002` for an op kind that does not fit the spec form, `WRD0102` for the operand count, `WRD0101` for widths (including width 0 and above `MAX_WIDTH`), `WRD0109` for attributes, `WRD0106` for an instance that does not match its callee. `Bits::from_u64` and `Bits::from_words` give `WRD0115` when a bit is set above the width. `set_arg` and `replace_uses` keep widths and the asynchronous reset rule. `kill_op` gives `WRD0004` for a port op and `WRD0001` while a live op reads a result, except the op itself. `replace_uses_map` makes many replacements in one pass over the operand pool: every pair has one width (`WRD0101`) and no key is also a value of the map (`WRD0103`, because a chain would need an order). `kill_ops` kills a list of ops in one pass: `WRD0004` when the list holds a port, `WRD0001` when a live op outside the list reads a result of the list, and ops of the list may read each other. Both change nothing when they fail.

**Storage.** A `WordIr` is an extension of the design (`word`) and its frozen copy `golden()` is another (`word.golden`). Both write the same 18 sections under their own prefix, as copy-on-write columns: operand pool, constant pool, module, op and value tables, and a string pool (`strings.offsets` and `strings.bytes`). The load checks codes, ranges and references and gives `DB0106` for a violation. Beyond codes and ranges it checks the shape that later calls rely on: one result for every op except `output` (none) and `inst` (any), one operand for `output`, except in a library module, where `output` has one result and no operand, a known `icmp` predicate, and the constant pool range. It never checks the semantic rules; that is the verifier. The derived string index and port lists are shared by clones. A reader never allocates by a count from the file.

**Verifier.** `sc_word::verify(ir, dp_regions, opts)` checks a value and returns a `Report`: sorted diagnostics (by code, object kind and ID) and the list of ops whose select is assumed one-hot. `Report::is_ok` is true when no diagnostic is an error. It reads every reference through a range check, so a broken value gives diagnostics, not a panic. Callers run it after every pass when `cfg!(debug_assertions)`, and on demand. The invariants and their codes:

- Widths, operand counts and attributes of every live op follow the table above (`WRD0101`, `WRD0102`, `WRD0109`). A constant has its pool range, the right word count and zero bits above its width (`WRD0109`). A `reg` with flags that name an asynchronous reset without a reset, or a bit above bit 2, or an asynchronous reset value that is not a `const` result, is `WRD0109`.
- Operands are live values of the module of their op (`WRD0103`).
- A library module holds only `input` and `output` ops (`WRD0118`); its outputs have one result and list inputs only, each once and in input order (`WRD0119`).
- One driver per value: `values.op` and the result ranges agree, and each value of a live op is in the result range of exactly one live op (`WRD0113`). Live port names of a module are unique across inputs and outputs (`WRD0105`). Live module names are unique (`WRD0112`). The name of a module or port is a string of the string table (`WRD0117`). An op other than `inst` makes one result, or none for `output` (`WRD0116`).
- An `inst` has a live callee, and its argument count and widths and its result count and widths match the callee ports (`WRD0106`). The hierarchy has no recursion (`WRD0114`).
- No combinational cycle (`WRD0104`; the message lists the ops of one cycle in ID order, one cycle per module). Edges run from an operand to the results of its user, except all operands of `reg` and `latch` and the `en` and `te` operands of `clock_gate`. An `inst` adds an edge from each argument to each result that the callee reaches combinationally from the matching input. Modules are visited callee first and a callee's input to output paths are computed only when it is instantiated. The cycle search is an iterative depth-first search with an explicit stack. The summary of a module (the outputs, by position, that each input reaches) is two iterative passes from the input values, with no recursion and no hash order. The first groups the values into strongly connected components (Tarjan, "Depth-First Search and Linear Graph Algorithms", SIAM J. Comput. 1(2), 1972, so values on a cycle share one set; a module with a cycle is still summarised) and counts the edges that read each value. The second takes the components in Tarjan's order, which is reverse topological, and gives each the bitset of the outputs it reaches: its own outputs and the union of the sets of its successors (the union dataflow of Aho, Lam, Sethi and Ullman, "Compilers", 2nd ed., 2006, chapter 9). A set is dropped after its last reading edge or input. The graph is the one of the cycle search, so `reg` and `latch` cut every operand, `clock_gate` keeps its clock only, an `inst` has the edges of its callee's summary, and the output of a library module is its own result with the dependency inputs as its paths. Values are the nodes, so the granularity is the word, and the result is the same as the earlier search of one cone per input, which stays in the tests as the reference. The cost is a visit per value and edge plus a union of `outputs / 64` words per edge between components. Memory is the graph, five `u32` per value (Tarjan index, low link, stack mark, reader count and component), a `usize` start, a `u32` count and a set slot per component, plus the sets still to be read (each `outputs / 64` words, and no more than one per component). A set that an input still reads stays until the summary is built, so the worst case is one set per input, which is the size of the summary itself (`inputs` times `outputs / 64` words); the sets of inner components are freed on the way, so the bound is the live frontier, not one set per component.
- Region tags (`WRD0107`): every row (live or killed) has a tag below the table length; live rows of a working value name a live region; all live ops of one region are in one module (working value only). A golden value is checked for range only, because its tags may name a region that was dissolved later.
- Canonical order (`WRD0108`): the result ranges of all ops, live or killed, follow the op order without gaps and cover the value table, and port indices count 0 to n-1 in op order for each direction of each module. A killed port op is `WRD0120`.
- `onehot_mux` (`WRD0110`, `WRD0111`): a `OneHotProver` is asked about the select of each live op. `Proved` gives nothing. `Unknown` gives the note `WRD0110` and lists the op in `Report.assumed`. `Refuted` gives the warning `WRD0111`. The `StructuralProver` decides a `const` select (one set bit is proved, any other count is refuted) and answers `Unknown` for every other select, so a `const 0` select warns. A SAT prover can replace it through the trait. The budget `word.onehot_conflicts` (default 1000, semantic, experimental) is passed to the prover. Provenance: proposed, to be measured.

**Region tags.** Each op has a datapath region tag (`ops.dp_region`). No method changes a tag except `clear_dp_region` and `merge_dp_region`, which are what `Extension::retag` calls for a working value. A golden value keeps its tags. A tag is checked against the row count of the core region table on load (`DB0106`); a dissolved region is allowed.

**Text form.** `sc_word::print(ir, design)` writes a Word IR as canonical text and `sc_word::parse(text, file, txn)` reads it back. It is a format for tests and debugging, not a published format, so it has no construct inventory. The grammar is line based:

```text
sc.word 1
dp_region #0 "mac_0"
module "top" {
  %0 = input "clk" : i1
  %1 = input "x" : i8
  %2 = const 0x2a : i8
  %3 = inst "sub" "u0" (%1, %2) : i8
  %4 = reg %0, %3 en %5 rst async %6, %2 : i8 loc "top.sv" 120..131
  output "q" %4
}
```

A line is `[%v, ... =] <op> <operands> [: <types>] [#<region>] [loc "<file>" <start>..<end>]`. A library module is written `library "<cell>" {` instead of `module`; its outputs have a result and a type, and list the inputs they depend on: `%2 = output "GCLK" %0, %1 : i1`, or `%3 = output "Q" : i1` for none. Every result has a type, listed in order for an `inst`; an `inst` with no outputs has no `=` and no type. Op names are the dotted names without `word.`. Forms: `icmp <pred> %a, %b`, `slice %a, <low>`, `replicate %a, <count>`, `reg %clk, %d [en %e] [rst sync|async %r, %v]`, `inst "<callee>" "<name>" (<args>)`. Strings use `\"`, `\\`, `\n` and `\xHH` (control bytes) as escapes and other UTF-8 as it is. Constants are lower-case hex without leading zeros (`0x0` for zero) and must fit their type.

The printer lists live modules and live ops in ID order, numbers values `%k` densely per module in print order, and numbers the regions of live ops `#k` densely in region ID order, so the text of two equal values is the same. The parser accepts exactly this form: single spaces (none before `,`, `)`, `..` and the line end, none after `(` and `..`), two spaces of indent in a module, `\n` after every line including the last, no blank lines, lower-case hex and decimal numbers without leading zeros, `\xHH` only for control characters other than newline, and the `dp_region` lines before the modules. Anything else is `WRD0201` with a span. Value names `%[A-Za-z0-9_.]+` and region names `#[0-9]+` are free; forward references to values and modules resolve in two passes.

`parse` returns the IR and the notes and warnings of the verifier, or every diagnostic of a failure (errors, warnings and notes). It runs the verifier with the structural prover against the region table with the declared regions appended, and creates the regions in the transaction only when there is no error, so a failing call leaves the transaction as it was. A declared region that no op uses is `WRD0207`, because the printer lists only used regions.

Codes: `WRD0201` syntax or non-canonical form (the keyword `library` or `module` opens a module), `WRD0202` unknown name, `WRD0203` name defined twice (value, region or module; a module at its second line), `WRD0204` missing or unsupported header, `WRD0205` budget exceeded, `WRD0206` type width outside 1 to `MAX_WIDTH`, `WRD0207` unused region, and `WRD0115` for a constant that does not fit its type; each carries a span. The reader never panics on any input. It has no nesting, so it needs no depth limit. Two budgets bound its memory: `MAX_TEXT_BYTES` (2^26 bytes of text) and `MAX_CONST_WORDS` (2^22 words for all constants together, because a constant has the words of its width, not of its digits). Both are checked before anything is allocated for them, so memory use is bounded by these two constants and not by a count in the text.

## Evidence

- Spec section 3 of the M2 synthesis design.
- CIRCT `Combinational.td`, `SeqOps.td` and the Comb dialect rationale at commit `59b984a55383732e1b15eb5924c66b306574b21c`: op semantics, signedness on the ops, `onehot` selects and clock gates.
- Instance summaries, measured with `crates/sc-word/benches/verify_summary.rs` (divan, 10 samples, `cargo bench -p sc-word --bench verify_summary`, optimised build, 16 cores, shared host). Input: a callee with `w` inputs and `w` outputs of 8 bits, one XOR chain over all inputs, output `i` = chain AND input `i` (so every output cone holds the whole chain), instantiated once by a top module; the time is a whole `verify` call. Fastest of 10 samples, best of three runs on a loaded host (load average 8 to 13 at the start of each run, so slower samples vary by 10 % or more), per-input search against the bitset pass (this run used one sorted list of edge pairs):

| `w` | Per-input search (ms) | Bitset pass (ms) | Speed-up |
| --- | --- | --- | --- |
| 1000 | 18.0 | 11.4 | 1.6x |
| 2000 | 68.4 | 50.4 | 1.4x |
| 4000 | 288 | 228 | 1.3x |

  The per-input search is not in the tree except as the test reference, so these numbers cannot be reproduced. The search costs `w` inputs times a cone of `2w` values, and every output cone holds the whole chain; the bitset pass visits each value and edge once. The summary is `w` by `w`, and the instance in the top module turns it into `w` squared edges, which no summary algorithm removes, so the speed-up is a constant factor that shrinks with `w`.
- The edges of the graph, same bench and host. The graph is built in two passes over the ops: the first counts the edges of each source value, the second places each target in the row of its source, and then each row is sorted and deduplicated alone. There is no list of pairs and no global sort, and a row is ascending and without repeats, so the cycle search reads the edges in the same order and `WRD0104` lists the same ops. The nodes of the results of an op are looked up once per op. The cost is two walks over the edges, a sort of each row (a row of an instance arrives as sorted runs) and a `u32` per edge. Fastest of 5 runs of 10 samples, load average 35 to 39 at the start of each run (5 runs, slower samples vary by 10 % or more):

| `w` | `verify` (ms) |
| --- | --- |
| 1000 | 9.5 |
| 2000 | 31.1 |
| 4000 | 126.5 |

  The edge build is the larger cost. In one iteration of a separate, instrumented run at `w` = 4000 (load average 46 to 58, so the parts add up to more than the table), `Graph::build` of the top module took 113 ms and the summary of the callee 40 ms; over five such runs the build was 2.8 to 3.4 times the summary. The instance adds `w` squared = 16 million edges, and the build visits each twice.
- What would change the edge build: a per-source bitset needs `nodes` squared bits, which is more than the edges unless the graph is dense, so it pays only for a dense module. Merging the sorted runs of a row avoids the row sort, but the other ops add runs of their own, so it needs a merge per row. Neither was measured. The build stays as it is until a module has enough instance edges for the row sort to show in a profile.
- `graph_equals_pair_list_reference` (256 cases, fixed seed, the generator of `summaries_equal_reference`) builds every module twice, by the counting pass and by the sorted pair list kept in the test module, and compares the values, offsets and targets. Making a clock gate keep its second operand makes it fail.
- `crates/sc-word/src/verify/cycle_tests.rs`: `summary_of_a_loop_reads_every_output_in_it`, `register_and_clock_gate_cut_summary_paths`, `library_summary_follows_the_listed_inputs` and the property test `summaries_equal_reference` (256 cases, fixed seed: three chained modules of random `and`, `xor`, `not`, `reg` and `clock_gate` ops, instances and outputs, sometimes with a library module at the bottom, and ops rewired to read one of their readers so that cycles occur; the summaries of every module and the number of `WRD0104` diagnostics are compared with the earlier per-input search kept in the test module; the test asserts that at least a quarter of the cases have a cycle and a summary that reaches an output, and 167 of 256 do).
- Tests in `crates/sc-word/src`: `op_codes_are_pinned`, `add_op_checks_local_rules`, `reg_checks`, `async_reset_value_not_const_is_wrd0109`, `reset_flag_bits_not_valid_is_wrd0109`, `results_follow_op_order`, `kill_used_op_is_wrd0001`, `killing_a_port_is_wrd0004`, `replace_uses_counts`, `replace_uses_map_one_pass` (10 000 placeholders in one call, same text as one `replace_uses` per placeholder), `replace_uses_map_rejects_chain`, `kill_ops_checks_users`, `dp_region_tags_change_only_by_clear_or_merge` (256 cases), `word_checkpoint_round_trip` (second write byte-identical), `word_edit_shares_unchanged_chunks` (70 000 ops, one operand changed: the chunks before it are shared), `word_load_rejects_bad_codes`, `word_load_rejects_dp_region_out_of_range`, `retag_changes_working_not_golden`, `word_sections_match_def`, `library_module_holds_only_ports`, `library_module_can_be_instantiated`, `library_flag_is_content`, `library_module_survives_checkpoint`, `word_load_rejects_bad_library_shapes`; for the verifier `verify_accepts_builder_output` (128 cases), `library_instance_verifies`, `library_output_without_dependencies_has_no_paths`, `library_output_form_is_wrd0119`, `library_module_body_is_wrd0118`, `library_output_shape_is_checked`, `library_instance_in_loop_is_wrd0104`, `comb_cycle_is_wrd0104`, `inst_summary_cycle_is_wrd0104`, `inst_summary_is_per_port`, `clock_gate_enable_cuts_cycle`, `two_drivers_is_wrd0113`, `killed_port_is_wrd0120`, `recursive_hierarchy_is_wrd0114`, `golden_verifies_after_dissolve`, `onehot_const_zero_warns`, `diagnostics_are_sorted`, `knob_default_matches_spec`; for the text form `canonical_examples_round_trip`, `every_op_kind_has_an_example`, `generated_ir_round_trips` (128 cases), `forward_reference_through_reg`, `escaped_names_round_trip`, `wide_constant_round_trips`, `zero_output_inst_round_trips`, `multi_output_inst_round_trips`, `empty_module_round_trips`, `library_module_round_trips`, `library_module_errors_have_spans`, `parse_errors_have_spans` (messages and spans), `only_the_canonical_form_is_accepted`, `parse_runs_verifier`, `success_returns_notes_and_warnings`, `failure_returns_notes_too`, `failed_parse_creates_no_regions`, `regions_follow_the_existing_ones`, `empty_text_is_wrd0204`, `limits_are_wrd0205`, `random_bytes_never_panic`, `random_bytes_after_a_header_never_panic` and `mutated_examples_never_panic` (512 cases each).

## Revisit when

- Before the first optimisation pass: add a pass-local `Users` index (`kill_op` and `replace_uses` scan every op today), `ops_by_module()` (`ops_of` scans every op today), and a sweep that removes dead cycles.
- A design needs inout ports, memory nodes or a value wider than `MAX_WIDTH`.
