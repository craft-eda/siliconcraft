---
title: Certificates and traces
description: The AIGER 1.9 files of the equivalence checker, the trace format, and the crates that read and write them.
---

The equivalence checker states every claim as an AIGER file that an external checker reads. This page describes the file format, the writer, the trace format and the waveform output of `sc-equiv-aig`.

## Format

The certified format is AIGER 1.9 [@aiger11]. It carries the bad-state section (`B`) and the uninitialised latch, which the miter needs. A file written here holds inputs, latches, outputs, bad-state properties and gates. It never holds a constraint, justice or fairness section, so the header has at most six fields (`M I L O A B`). A latch without an initial value is written with its own literal as the reset literal, the form of AIGER 1.9.

## Writer crate and readers

The writer is `flussab-aiger` (0BSD, binary and ASCII, reader and writer, version 0.1.1, released September 2024, repository `jix/flussab`, the author of the SAT tools in the same field). Its buffered output type comes from `flussab` (0BSD, version 0.3.1, released November 2023, same repository; the format is stable and the crate has few users beyond this one). We checked the options before writing code:

| Option | Licence | Fit |
|---|---|---|
| `flussab-aiger` | 0BSD | Reads and writes both forms, AIGER 1.9 sections and symbols. Chosen for the writer. |
| `aiger` (C library of the format authors) | MIT | Not Rust; it is part of the trusted checker already, so it must not also be our oracle. |
| own writer | n/a | Would be checked only against itself. |

The trace check does not read a model with `flussab-aiger`. It reads with `sc_aiger::read`, so the reader is independent of the library that wrote the file. The tests use the `flussab-aiger` reader as a control: every file the writer produces is read back in both forms and compared field by field with the expected numbering.

## Writer guarantees

- Round trip: input, latch, gate, output and bad counts, the initial values, the symbol table and the comment come back unchanged through the reference reader, in both forms.
- No optimisation: no hashing, no folding, no trimming. Every gate of the graph is written, equal gates included.
- Numbering: inputs first, then latches, then gates, each in creation order. A gate writes its larger operand literal first, as the binary form needs.
- Symbols: one line for each named input, latch, output and bad (`i0 name`). A name with a line break is refused with `InvalidInput`, because it would end the symbol line.
- Comment: the fixed text `sc-equiv-aig`. The file holds no time stamp, no host and no path, so the same graph gives the same bytes at every run.

## Traces

A trace is the AIGER witness format [@aiger11], the one the model checking competition uses. The certificate checker (certifaiger) does not read it; the trace check replays it itself (see below). The reader and `eval` follow the simulator `aigsim` of the format authors: leading `c` lines are comments, an initial value that contradicts a reset value is refused, and so is text after the final dot.

```text
1
b0 b3
010
101
000
.
```

The first line is `1`, the second lists the violated bad properties, the third gives the value of every latch before step 0, each following line gives the inputs of one step, and `.` ends the trace. The reader refuses a value other than `0` and `1` (a don't-care `x` is not a full trace), a step of another width, a missing final dot and a first line other than `1`, each with its line number. It never panics on its input.

`eval` runs a graph on a trace. A latch with a reset value starts at it; a free latch takes the trace value. `check_shape` refuses an initial value that contradicts a reset value. The result holds the value of every variable in every step as one bit each, so a bad property, an output or a word of the miter can be read at any step. `Trace::check_shape` refuses a trace with a wrong number of values before the run.

## Trace check

`check_trace(model, trace, claim)` in `sc-equiv-aig` confirms a counterexample or cover trace that the search produced. The caller picks the model file: the miter `model.aig` for `Claim::Bad(i)`, the cover model `cover.aig` for `Claim::Cover(i)`; both name a bad-state property of that file. The checker reads the model with `sc_aiger::read` (ASCII or binary) and the witness with `read_witness`, and replays the trace with the evaluator of `sc-equiv-aig`. The reader is `sc_aiger`'s and not the writer's library, so a defect of `flussab-aiger` that writes a wrong file is not shared by the check that reads it back.

- A file with a constraint, justice or fairness section is refused (`Unsupported`). A model without a bad-state section has no property: the claim gives `NoSuchProperty`, outputs are not read as bad states.
- The property line of the trace has to name `b<i>` (`ClaimNotNamed`). A trace of another shape than the model, or with a start value that contradicts a latch reset, gives a `Shape` error; a free latch starts at the trace value. A trace without a step gives `NoSteps`.
- The verdict is `Confirmed { step }` when the property holds in the last step, and `NotReached` when it does not. The property may hold in earlier steps too; `step` is always the last step.
- Cost: reading is linear in the file; a model that is not in binary order is reencoded in $O(A \log A)$ for `A` gates. The replay takes time linear in steps times variables and keeps two rows of values (the current and the previous step), so its memory does not grow with the trace.
- Test controls: the tests write models with `flussab-aiger` (the writer of this crate) and compare the check with `eval` of the graph that was written, in both forms. Values worked out by hand check the latch timing and the start states. A real-tool test (`aigsim_real`, run by `cargo xtask equiv cert-real`) runs the pinned `aigsim -c` on generated models and traces: `Confirmed` must be the first prefix it accepts, `NotReached` every shorter one.

## Waveforms

`write_vcd` writes the values of named signals (lists of literals, least significant bit first) as VCD, one time unit for each step. The writer is the `vcd` crate (MIT, no dependencies, version 0.7.0, last release July 2023, repository `kevinmehall/rust-vcd`, about 300 thousand downloads; the VCD format does not change, so a quiet repository is no risk). We keep it over an own writer because it handles the identifier codes and the header commands, and it adds nothing we do not ask for: no date, so the output is a function of the evaluation and the signal list. After time 0 only the changes are written. A literal that is not in the graph is refused with `InvalidInput`.

## The certificate

A certificate is two AIGER files: the model (`model.aig`, one bad per output bit) and the witness, a circuit in the certifaiger form [@certifaiger-repo] [@yu-cav21] that holds the inductive invariant of the search, one lemma for each bad. The checker accepts only a witness that simulates the model and whose invariant is inductive and safe. A claim for a bit is certified only when the checker accepts the whole pair.

When the induction proves some bads only, and among them every cell input bad (`inst:<instance>.<pin>[i]`; the shared outputs of the library cells are sound only while the cells read the same values on both sides), the run writes `model-partial.aig`: the cone of influence of the kept bads in `model.aig` [@clarke99] (`cone.rs`), closed under the lemmas: every input, the latches and gates that the kept bads and the reset marker `first` read, directly or through the next state of a latch, and every lemma that touches them. A lemma touches the cut when one of its variables, or the x rail of one of its guards, is a function of a latch of the cut, directly or through gates (inputs do not count: a lemma holds for every input). It is taken whole, with the fan-in of its variables and the next states of their latches, and the new latches may make more lemmas touch the cut, to a fixed point (one worklist pass, `O(size + lemma variables)`). The lemmas left outside are functions of latches outside the cut and of the inputs, which the cut does not read: with `first` 0, any state of the cut extends by the outside part of any state one step after reset, where every lemma holds for every input (`Base` and `Inductive` on `model.aig`), and with `first` 1 they hold vacuously, so the lemmas inside are inductive on the cut when all of them are on `model.aig`. A cut to the cone of the bads alone is not enough: two registers of the cone can be equal only because each equals a register outside it, or a lemma can constrain a gate that no bad reads. The cut has the same gates, next states and initial values, and the kept bads in their order; written by the trusted writer. In every run on the same inputs a kept bad has the same value in the cone as in `model.aig`. The witness `witness-partial.aig` holds the lemmas that lie inside the cone (their literals and the x rails of their guards), and the checker is asked about this pair (log `checker-partial.log`); a lemma left out can only make the check fail. `stats.json` counts `cert-partial-latches`, `cert-partial-ands` and `cert-partial-lemmas`. Only the bits whose bads an accepted certificate covers are proved, and a bit of a three-state port only when both its bads (`port[i].en` and `port[i]`) are; a rejected partial witness proves no bit, and a partial proof that leaves a cell input bad open is not checked. `model.aig` stays the model of the verdict: a partial file only makes a claim about the bads it keeps, and each of those is a bad of `model.aig` over the part of the circuit it depends on, so its proof is a proof of that bad of `model.aig`. The cut is the trusted step of a partial proof.

## The checks

The pinned `check` script of certifaiger builds one SAT instance for each check and solves them in parallel. Nine are reported, in three groups [@certifaiger-repo]:

| Group | Checks | Meaning |
|---|---|---|
| Simulation | `Reset`, `Transition`, `Safety`, `Liveness` | The witness starts where the model starts, follows the model's transition, and its safety implies the model's. `Liveness` is the same for the fairness and justice properties. |
| Inductive | `Base`, `Inductive` | The invariant holds in the reset states and is closed under the transition. |
| Ranked | `Decrease`, `Closure`, `Consistent` | The obligations of ranking functions for liveness witnesses. |

A model of this check has no liveness property, so the last two groups hold trivially for it. Every instance must be unsatisfiable.

## LRAT

CaDiCaL writes an LRAT proof for each instance and lrat-trim checks it [@lrat17] [@lrat-trim23], so an answer of the solver is never taken on trust. An instance counts only when the solver answered `UNSATISFIABLE` and lrat-trim printed `VERIFIED` for it.

## Why certifaiger unmodified

The checker is the code of its authors at a pinned revision, built from nix inputs with no edit to its scripts (see [Equivalence tools](/design/equivalence-check/tools/)). It is the independent oracle: the own split checker decides by default, and certifaiger runs for the agreement tests, the nightly `equiv cert-real` and fuzzing, or when `equiv.checker = certifaiger` is set. A modified checker would be our own code in the trust base of that oracle. The driver only runs it and reads its output.

## The judge

`sc_equiv_cert::certifaiger::judge` is a pure function of the accept pattern, the exit status and the two output streams. It reads the output of the pinned build only:

- Accepted: exit status 0, the lines `safe` and `Certificate check passed`, a last line `valid witness`, exactly the nine checks above each with a solver result and a verified proof, nine `UNSATISFIABLE` and nine `VERIFIED` lines, no `SATISFIABLE` line and no failure line.
- Rejected: exit status 1 and a failure line of the script (`Error: <check> check failed` or `Error: <check> proof check failed`). The script prints the first form for every solver exit other than 20, a crash or a kill included, so the run also needs at least as many `s SATISFIABLE` lines as failed checks; otherwise it is not recognised. The same holds for `Error: <check> proof check failed`, which the script prints for every exit of lrat-trim other than 20: it is a rejection only if lrat-trim printed its own verdict (`lrat-trim: error: ...` or `lrat-trim: parse error in ...` on standard error, from `die` and the parse errors of the pinned lrat-trim), at least once for each failed proof. A crash or a kill of lrat-trim is not recognised. The checks named are the ones that failed. A forged witness fails with `Safety check failed`.
- Refused: exit status 1, the line the script prints when certifaiger itself fails ending in `exit code 1`, and one of three messages of certifaiger about the witness: `Error reading witness '<file>': <why>`, `Error: witness '<file>' is not reencoded` and `Unmapped witness resets not stratified`. A witness that cannot be read or is not a circuit the format allows is a rejection of the certificate. The same failure about the model, a crash (exit code 134), a kill (137) and a write error (`Error writing`) are failures of the run, not a rejection: they are not recognised. File names in messages are reduced to their base names.
- Bad exit: an exit status other than 0 and 1, or a signal.
- Not recognised: any other message of certifaiger on either stream next to a run without its failure line (a stray `Error reading ...` or `... is not reencoded`), and everything else, including a normal exit without the accept pattern, a missing input file (`missing file <name>`) and an accept line that lacks one of its companions. It is never an accept.

## Codes

`sc_equiv::cert::check` runs the tool through the `Runner` and maps the result:

| Result | Code |
|---|---|
| Rejected or refused | `EQV0006` |
| Bad exit | `EQV0009` |
| Stopped at the time or memory limit | `EQV0010` |
| Log or temporary directory cannot be written | `EQV0013` |
| Output not recognised, or a stream cut at its cap | `EQV0014` |
| Stopped by a cancellation | `EQV0015` (a cancelled job may also show the meter's `KRN0003` error for the same cancellation) |
| Tool unavailable or digest differs | `EQV0008` (from the runner) |

`sc_equiv::cert::check_own` runs the own checker (`equiv.checker = own`, see below) and maps its result: a rejected certificate or a refused witness is `EQV0006`, a model it does not read `EQV0019`, a solver or proof checker process that fails `EQV0009`, the time limit `EQV0010`, a log that cannot be written `EQV0013`. Its log `checker.log` starts with `checker: own`, then the outcome line and one line per obligation with its claims and failed claims.

## Temporary files and output

The script writes its work files (a CNF and an LRAT pipe for each check) under `TMPDIR`. The driver sets `TMPDIR` to a fresh directory `checker-tmp` next to the log and removes it after the run, also after a stop: the runner ends a stopped tool with `SIGKILL`, so the script cannot clean up. The standard output of the script goes to a file in that directory and is read line by line. Lines that start with `v ` are the satisfying assignment that CaDiCaL prints for a satisfiable instance; they are as long as the instance and are dropped, so a large failing check cannot push the failure line out of the capture. What remains is kept up to 4 MiB; a line longer than 64 KiB or a larger remainder cuts the output. Standard error is kept up to 64 KiB. Each cut is `EQV0014` and the message names the stream. Truncation is decided before the output is judged and before the log is written.

## The checker log

`equiv/cert/checker.log` is written for every run that reaches the tool and replaces the file of an earlier run. It has one line for the outcome and, when the output was judged, one line for each check with its solver result and its LRAT status, in the order of the enum (`Reset`, `Transition`, `Safety`, `Base`, `Inductive`, then the others by name). It holds no time, path or process id, so equal runs give equal logs.

```text
outcome: rejected, failed: Safety
Reset: result passed, lrat verified
Transition: result passed, lrat verified
Safety: result failed, lrat not reported
Base: result passed, lrat verified
Inductive: result passed, lrat verified
```

The other first lines are `outcome: accepted`, `outcome: refused by the checker: <message>`, `outcome: exit status <n> is not documented`, `outcome: killed by a signal`, `outcome: not recognised: <why>`, `outcome: stopped at <limit>` and `outcome: tool unavailable: <message>`.

## Scale

Trial on generated miters of register-correspondence designs (gold and implementation copies in one circuit, the implementation registers permuted and its logic restructured, 25 percent plain shift stages, 16x16 and 32x32 multiplier blocks; the witness is the model circuit plus one equality gate per register pair). Unmodified certifaiger 10.4.0 with CaDiCaL 3.0.1 and lrat-trim 0.2.1-rc2, 16 cores, a shared machine (load 8 to 40):

| Latches | AND gates (model / witness) | Wall | CPU | Peak memory |
|---|---|---|---|---|
| 9,984 | 80 thousand / 95 thousand | 51.8 s | 64.5 s | 682 MB |
| 99,968 | 0.80 million / 0.95 million | 889.6 s | 1,209 s | 4.7 GB |
| 999,936 | 8.03 million / 9.53 million | front end only, 13.8 s | 13.1 s | 8.0 GB |

At one million latches the front end alone (building the check circuit, 226 MB) needs 8.0 GB. The SAT phase was not run there. Extrapolating the two measured sizes (exponent about 1.5 for `Inductive` and 1.2 for `Transition`) gives about 6 hours for `Inductive` and 4 hours for `Transition`, one process each with memory well above 8 GB. This is an extrapolation, not a measurement. The time grows faster than the size: 10 times the latches cost 17 times the wall time. The time and memory limits of the `Runner` bound a run, and a stop is `EQV0010`. The test pairs of `nix/certifaiger-test` (three latches at most) take 0.6 s to 1.1 s, almost all of it process start.

## The own split checker

`sc_equiv_cert::check` decides the same obligations as certifaiger [@certifaiger-repo] [@yu-cav21] for a model and a witness without constraint, justice and fairness sections, split into one claim per latch or property. The knob `equiv.checker` selects it (`own`, the default) or certifaiger (`certifaiger`, the independent oracle). It uses the `CaDiCaL` and lrat-trim of the pinned certifaiger (the links in its `bin/` directory), so both checkers trust the same solver and proof checker.

The witness maps to the model by certifaiger's rules: its first `MAPPING <n>` comment and the `n` lines `<witness literal> <model literal>` after it, else the `=<n>` names of its inputs and latches, else its first inputs and latches are the model's, in order. A malformed `MAPPING` comment, a pair that is not a positive input or latch literal of each side, or a literal mapped twice is refused (`EQV0006`), and so is an intervention mapping (an `INTERVENTION ` comment or `<n>` in a name); certifaiger reads some of these differently, and the search never writes one. A property is a bad state, or an output of a file without bad states. With `K` the witness latches that the mapping shares:

| Obligation | Claim | How |
|---|---|---|
| `Reset` | per latch of `K`: a constant witness reset is the reset of the model latch it shares (a shared model input forces nothing) | constants, no SAT |
| `Transition` | per latch of `K`: its next state equals the next state of the model latch it shares, over the shared inputs and latches (shared with a model input: fails) | SAT, or the structural shortcut |
| `Safety` | per model property: the witness properties imply it | SAT with the cut hypothesis |
| `Base` | per witness property: it holds when every witness latch has its reset value | SAT |
| `Inductive` | per witness property: it holds after one step from a state where every property holds | SAT with the cut hypothesis |

Each obligation of certifaiger is an implication with one antecedent and a conjunction of the claims as consequent; the antecedents of `Reset` and `Transition` constrain distinct variables of `K` and are always satisfiable. So an obligation holds exactly when every claim holds. `Liveness`, `Decrease`, `Closure` and `Consistent` hold for a model without justice and fairness and are not checked. A claim counts as holding only when `CaDiCaL` answers unsatisfiable (exit 20) and lrat-trim verifies its LRAT proof (exit 20) [@lrat17] [@lrat-trim23], as in certifaiger's script. The proof goes through a named pipe from the solver to lrat-trim, so it is never held in memory or on disk.

The process solver creates the proof pipe with `rustix` on Linux. Version 1.1.5 does not expose FIFO creation on macOS [@rustix-115], so macOS uses the system `/usr/bin/mkfifo -m 600` utility [@posix-mkfifo], passed arguments directly without a shell. The pipe permits only owner reads and writes; creation failure stops the check. This avoids another dependency for one platform call. A safe FIFO creation API in `rustix` would remove the utility call.

Extensions beyond certifaiger, trusted logic outside any machine proof (their written soundness proof is a later item):

- Hypothesis cut: a `Safety` or `Inductive` claim assumes only the witness properties whose support (inputs and latches at the first step) lies inside the support of the claim. A smaller hypothesis can only make a claim fail. A claim that fails is checked again with the closure: every property connected to the claim through shared support. Only a failure there rejects.
- Chunking: up to `chunk` claims (64) of one obligation in one CNF as the disjunction of their violations; a satisfiable chunk is checked again claim by claim. A run of claims in input order that read the same smallest leaf (the product bits of one multiplier) is not split, up to four chunks.
- Structural shortcut: a `Transition` claim whose two next-state cones are the same gates, operand for operand, over the same shared variables holds without SAT.
- Constants are folded while encoding (`x & 0 = 0`, `x & 1 = x`, `x & x = x`, `x & !x = 0`); a chunk whose violations all fold to 0 holds without SAT.
- Sweep merge, after the cut-point sweeping of [@kuehlmann02]: a point is a witness variable `v` and the literal `r` of a smaller variable, claimed equal in every state of the invariant (at the first step). The candidates are the hints of the caller (`points`), and with `simulate` (off by default) the witness latches whose values agree, are opposite or are constant over a random simulation of the witness from its reset states (64 patterns, 32 steps, a fixed seed; inputs take a value that is a function of the input and the step, so they need no storage). A variable points to the first variable of its class, a constant one to the constant. Each point has a claim of its own: `v` differs from `r` under the witness properties whose support meets the support of the claim (one step of the closure; a point that needs more is not merged). The claims run in waves: a point is in the wave one above the highest wave of a point on a latch or gate in the cones of `v` and `r` (a point on an input is in the first wave), and a wave sees only the merges of the waves before it. In a point claim each class of merged points is cut: it is one free variable, so the CNF holds only the gates between the cuts (a cut only adds behaviours; a point it makes fail is not merged). A proved point is merged: in the encoding of a `Safety` or `Inductive` claim with the cut hypothesis (the closure retry, the only path that rejects, uses no merge) (and of a point claim of a later wave), `v` at the first step takes the value of `r`. `Reset`, `Transition` and `Base` never see a merge. A point whose claim fails is not merged; a satisfiable call drops the points that differ in the solver's assignment and calls again on the rest (the assignment is not checked; it only picks the next call, and values for another number of points than the call has are not used), and without an assignment the points are split in halves.
- Gates over the same two CNF literals are one variable (structural hashing), so the cones of gold and implementation that are the same gates over merged latches are one cone.

The sweep is sound by an argument on the obligations of the reference. `Safety` and `Inductive` have the whole invariant `W` at the first step as antecedent. A proved point `v = r` holds in every state where `W` holds: its claim was unsatisfiable under a hypothesis `H`, a part of `W`, with merges that (by induction over the waves) also hold wherever `W` holds, and with cuts, which only add assignments (a state of `W` sets each cut variable to the value of its class). So in any state `s` that satisfies `W`, every merged variable has the value of its literal, and evaluating the circuit with the merges gives the same values as without them (by induction in variable order: a literal is of a smaller variable). The hypothesis of a claim is chosen from its support without the merges, so a merge never removes a property from it. A satisfying assignment of the reference obligation (a state with `W`, a step, and a violated claim) is then also one of the merged CNF. An unsatisfiable merged claim therefore implies the reference claim. `Base` assumes the reset states and `Transition` assumes nothing, so a point need not hold there; neither sees a merge. The trusted part is this bookkeeping: that a merge enters the map only after the checked call that covers it, that the point claims of a wave see only earlier waves, and that only `Safety`, `Inductive` and later point claims read the map. Tests (`tests/it/sweep.rs`, the pairs also in `agree`): a point that simulation proposes but the invariant does not imply (`sweep-model.aag`, rejected by `Inductive`), a wrong hint that would close a non-inductive invariant (`hint-model.aag`), a true point that a merge in `Base` would use to accept a wrong reset (`merge-model.aag`), one that a merge in `Transition` would use to accept a wrong next state (`pair-transition.aag`), point claims of three waves over a negated chain of merges, a constant merge and two classes, where a wrong cut would prove a false point and accept a property that is not inductive (`cut-model.aag`), and a gate point whose literal reads a latch outside the closure of a claim that holds, so that a merge in the closure retry would reject it (`closure-model.aag`). Each of these mutations fails a test: merging without the claim, proving a point with its own merge, merging into `Base`, into `Transition` or into the closure retry, dropping the polarity of a chain or of a cut, swapping the constants of a cut, one cut variable for all classes, using solver values for fewer points than the call has (`short_solver_values_do_not_merge`), and not cutting the first variable of a class (the last only loses merges and is caught by their count).

Work runs on `equiv.jobs` threads (0, the default, is the available parallelism): the planning walks (the chunk keys and the structural shortcut) in blocks, then each wave of points, then the claims; each unit's result goes to its own slot, so the failed claims, the merged points and the log are the same at every thread count. Memory: the two circuits (eight bytes per gate and per latch, four per property), the support index of the witness properties (four bytes per property and support variable, twice), the simulation of the sweep (one word per gate, three words and two flags per latch, freed before the claims), the candidate points and the merges (one entry each), and per worker the CNF of one chunk.

### Its AIGER reader

`sc_equiv_cert::aiger::read` reads both forms of AIGER 1.9 [@aiger11] as the certificates use them. It refuses constraint, justice and fairness sections, a reset other than 0, 1 or the latch itself, and a file that is not reencoded (inputs, then latches, then gates numbered in order, $M = I + L + A$) or whose gates read a variable that is not smaller. Of the symbols and comments it keeps only the mappings. A symbol index is checked per kind, a second symbol for one index is refused, and a symbol or comment line is read whole or refused (longer than 64 KiB, or without a final newline), so no mapping is ever read from part of a line. It never panics on its input and allocates only for values it has read (a mutation test runs 20,000 mutated fixtures in both forms). The crate-first check: `flussab-aiger` (0BSD) is the writer of the models and the test reference reader of `sc-equiv-aig`, and the aiger C library is certifaiger's reader; the checker keeps its own reader (owner decision 20), so no defect of the writer's library or of certifaiger's reader is shared with the checker that is compared with certifaiger.

### Extra gates in the witness

A witness is a circuit of its own over the shared inputs and latches, so it may hold gates that the model does not have: AND gates over model signals and over earlier extra gates. A lemma over such a gate (`extra gate = model node`) is a bad of the witness like any other, proved by `Base` and `Inductive`. The checker needs no change for this: an extra gate only adds a witness signal, no obligation reads it except through a lemma, and a wrong definition gives a lemma that fails. The reader (see below) already refuses a gate that reads a later gate, itself (so every cycle), or a variable past the last one.

The witness builder takes the extra gates as a list in definition order (`Extras`: gate `k` has the variable after the model's last variable plus `k`), refuses the same three errors with a message of its own, and returns the witness literal of every model variable and extra gate. The partial model (the cone of influence, `cone::cut_with`) treats the extra gates as nodes of the graph: a lemma over an extra gate takes the gate, its definition and the model cone under it into the cone, and counts as touching the cone when a latch of the cone is under the gate. The extra gates of the cone are renumbered after the cut model's variables and are not gates of the cut model. The cut points for the checker (`Options.points`) are witness literals; `witness::points` turns model and extra-gate literals into those of the written witness, and the run passes an empty list unless the search supplies some.

Tests: `sc-equiv-search` (the three refusals), `reader.rs` of `sc-equiv-cert` (the reader refuses each with its reason), `cone.rs` of `sc-equiv` (a lemma over an extra gate is proved; a wrong definition is rejected with `Inductive`; the closure follows the gate), and the pairs `cone-extra-ok` and `cone-extra-wrong` of the agreement test.

### Agreement with certifaiger

certifaiger is the independent oracle of the own checker, which decides by default. The test `agree` of `sc-equiv-cert` (real tools, `nix develop .#synth`) runs both on every pair of the repository (the fixtures of `sc-equiv-cert`, the certificates of `sc-equiv-search` and the pairs of `nix/certifaiger-test`, 25 pairs, 14 of them rejected; the pairs of the sweep tests also with their hints) and on 30 seeded wrong certificates of the search fixtures (each lemma dropped in turn, each witness latch with a negated next state, each constant witness reset flipped). Both give the same verdict and the same failed checks, at 1 and 4 threads. The tests of the checker without the tools use an in-process DPLL solver and the verdicts certifaiger gave on the same pairs. Each check of the checker is proved by a mutation that one of these tests catches: ignoring `Reset`, dropping `Transition` by an always-true shortcut, dropping `Safety`, `Base` or `Inductive`, a closure or a chunk recheck that always holds.

### Measurements

The synthetic ladder of the trial above (same generator; the witness is the model circuit plus one equality per register pair), `chunk` 64, structural shortcut on, no cut-point sweep, on a shared 16-core host (load average 8 to 70 during the runs). Wall time, peak resident set of the checker process (the solver processes are not counted), and the bytes the checker holds for the two circuits and the support index against the two binary files:

| Latches | Threads | Wall | Peak memory | Held / files | SAT calls | Verdict |
|---|---|---|---|---|---|---|
| 9,984 | 1 | 23.3 s | 7 MiB | 2.5 MB / 0.7 MB | 161 | accepted |
| 9,984 | 16 | 9.9 s | 10 MiB | | 161 | accepted |
| 99,968 | 1 | 96.6 s | 23 MiB | 20.8 MB / 7.3 MB | 1,611 | accepted |
| 99,968 | 16 | 11.6 s | 46 MiB | | 1,611 | accepted |
| 999,936 | 1 | 898.9 s | 198 MiB | 235 MB / 82 MB | 16,105 | accepted |
| 999,936 | 16 | 117.4 s | 237 MiB | | 16,105 | accepted |

Every Transition claim of the ladder takes the structural shortcut. The negative controls of the trial (a lemma replaced by an equality of unrelated registers, one model gate negated) are rejected at every size with the failed check named (`Inductive`, `Transition`). The wall time is dominated by the `Inductive` chunks of the 32x32 multiplier blocks (one chunk took 8 s to 69 s depending on how the product bits fell into chunks); the cut-point sweep of the trial, which removes that cost, is not built. The memory held is about 2.9 times the binary files (eight bytes per gate against about 2.5 in the file); the target of at most 2x is not met.

Back to back on the same host, unmodified certifaiger took 32.5 s on the 9,984-latch pair (accepted) and 30.4 s on its `neg-lemma` control (`Inductive` failed, as the own checker reports). On the larger pairs it was not run again (the trial above: 890 s at 100k, the front end alone 8 GB at 1M).
