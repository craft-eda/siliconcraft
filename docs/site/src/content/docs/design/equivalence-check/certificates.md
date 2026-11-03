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
- Cost: reading is linear in the file; a model that is not in binary order is reencoded in `O(A log A)` for `A` gates. The replay takes time linear in steps times variables and keeps two rows of values (the current and the previous step), so its memory does not grow with the trace.
- Test controls: the tests write models with `flussab-aiger` (the writer of this crate) and compare the check with `eval` of the graph that was written, in both forms. Values worked out by hand check the latch timing and the start states. A real-tool test (`aigsim_real`, run by `cargo xtask equiv cert-real`) runs the pinned `aigsim -c` on generated models and traces: `Confirmed` must be the first prefix it accepts, `NotReached` every shorter one.

## Waveforms

`write_vcd` writes the values of named signals (lists of literals, least significant bit first) as VCD, one time unit for each step. The writer is the `vcd` crate (MIT, no dependencies, version 0.7.0, last release July 2023, repository `kevinmehall/rust-vcd`, about 300 thousand downloads; the VCD format does not change, so a quiet repository is no risk). We keep it over an own writer because it handles the identifier codes and the header commands, and it adds nothing we do not ask for: no date, so the output is a function of the evaluation and the signal list. After time 0 only the changes are written. A literal that is not in the graph is refused with `InvalidInput`.

## The certificate

A certificate is two AIGER files: the model (`model.aig`, one bad per output bit) and the witness, a circuit in the certifaiger form [@certifaiger-repo] [@yu-cav21] that holds the inductive invariant of the search, one lemma for each bad. The checker accepts only a witness that simulates the model and whose invariant is inductive and safe. A claim for a bit is certified only when the checker accepts the whole pair.

When the induction proves some bads only, and among them every cell input bad (`inst:<instance>.<pin>[i]`; the shared outputs of the library cells are sound only while the cells read the same values on both sides), the run writes `model-partial.aig`: the cone of influence of the kept bads in `model.aig` [@clarke99] (`cone.rs`): every input, the latches and gates that the kept bads and the reset marker `first` read, directly or through the next state of a latch, with the same gates, next states and initial values, and the kept bads in their order; written by the trusted writer. In every run on the same inputs a kept bad has the same value in the cone as in `model.aig`. The witness `witness-partial.aig` holds the lemmas that lie inside the cone (their literals and the x rails of their guards), and the checker is asked about this pair (log `checker-partial.log`); a lemma left out can only make the check fail. `stats.json` counts `cert-partial-latches`, `cert-partial-ands` and `cert-partial-lemmas`. Only the bits whose bads an accepted certificate covers are proved, and a bit of a three-state port only when both its bads (`port[i].en` and `port[i]`) are; a rejected partial witness proves no bit, and a partial proof that leaves a cell input bad open is not checked. `model.aig` stays the model of the verdict: a partial file only makes a claim about the bads it keeps, and each of those is a bad of `model.aig` over the part of the circuit it depends on, so its proof is a proof of that bad of `model.aig`. The cut is the trusted step of a partial proof.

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

The checker is the code of its authors at a pinned revision, built from nix inputs with no edit to its scripts (see [Equivalence tools](/design/equivalence-check/tools/)). A modified checker would be our own code in the trust base. The driver only runs it and reads its output.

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
