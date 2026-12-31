# sc-prove

## Purpose

Layer 2, see `xtask/layers.toml`; same-layer exceptions `sc-kernel`, `sc-sat` and `sc-sim`. The shared proof engine: it decides claims about a small AND/XOR graph. It is not trusted. It holds:

- `cnf.rs` and `miter.rs` keep their own encoders (lazy, proof logging) and do not use `sc_sat::Circuit`: a bug of the shared builder must not hide in the prover.
- the graph (`cone.rs`): `Cone` (node 0 the constant 0, leaves and gates in topological order, the first side, then after `second_side` the gates of the second; 8 bytes a node), its `Lit` and `ConeError`. The caller copies its logic in, at a cost linear in it;
- the question and the answer (`task.rs`): `Task` (cone, goals, hints, `ProveOpts`, `stop_at_open`), `Goal` (`Equal`, `BothZero`), `Hint`, `Outcome` (a `Verdict` for each goal: `Proved { steps }`, `Refuted(assignment)`, `Open(Cause)`; the `Proof`; `Stats`), `ProveError`, `HintCounts`, `MEMBER_TRIES`;
- the proof list (`proof.rs`): `Proof` (the `Step`s in order, each with its `Rule`: `Hash` names the gate with the same structure, `Table` the points and gates of `local::Cut`; and the entries of the cuts, parities and words); `append` renumbers the entries, `map` renames the nodes;
- the sweep (`sweep.rs`): `prove`, SAT sweeping on one solver, and `simulate`, patterns only. `Pass` is one pass: hashing, hints, `reduce_first`, `sweep_second`, the goals (`decide`) and `escalate`; `ask` is the one question about a candidate pair (parities, then the solver); `prove` runs a second pass over the goals that stay open;
- the shared sweep (`shared.rs`): `prove_shared` (`prove_shared_so_far` gives the verdicts at a stop too, for a report only) with `SharedOpts` (`pairs`, `conflicts`: the bounds of a task; `carries`; `refuted`: the effort for the rest once a goal is refuted; `copied`: the first side holds a copy of logic of the second, so its own equal nodes are reduced too; `alone`: the longer calls of a pair before its word is asked), the same sweep in parallel. `shared/alone.rs` asks the word of a hard pair (`Task::words`) as a question of its own and moves the proof into that of the whole question. `Stats::conflicts` counts the conflicts by step (`Spent`), and which of them are taken from the allowance. `Run` holds the state of the whole cone between rounds (one replacement per node, the readers, the table of gate keys, a 64-bit digest of the values of each node); `rounds` gives the nodes in question to tasks (`assign`), runs each on its own `Copied` cone with a `Pass::part` and commits what they found in task order (`commit`: merges, `settle` for the hashing above them, `match_first` for the truth tables above them, `refine` for the counterexamples); `roots` asks the open pairs again while the nodes over them wait; `words` proves words between the sweep and `roots`, then the carries inside those that hold (`SharedOpts::carries`), and searches with the nodes of one side apart that only a proof merged (`apart`, `word::Reading`) when no word is found otherwise; `drop_unread` takes the pairs out that no open goal reads; `ask_goals` and `escalate` ask the goals;
- parities (`parity.rs`): `reduce` gives the equations over GF(2) that take a pair to a few terms, and the terms;
- words: `adders.rs` finds them (`Logic`, the logic as it was given with the node that stands for each node; `Adders`, sums by cuts, carries by values, `words` the chains with the carries inside them), `algebra.rs` rewrites sums of bits (`Sum`) and tells how far a form is 0 (`zero_modulo`), `word.rs` proves one word (`Block`: `solve` chooses the adders, `close` takes one from a difference that is left, `prove_adders` asks the solver, `holds` is the last check) and has the entry of the proof (`WordProof`, `Adder`);
- missing sums (`low_sums.rs`): `add_low_sums` writes the low bits of a sum that the second side does not have as gates of its own, before the question is asked. The gates are definitions and their goals are goals like any other;
- integers modulo `2^w` and linear forms (`linear.rs`: `Coef`, `Form`), used by `sc-synth` `lower/prove.rs` too;
- the solver side (`miter.rs`): `Miter`, the encoder with its solver, the restarts, the calls with their decisions restricted to the cones asked about, and every merge (`take`, `merge`, `merge_proved`), which is where a `Step` is recorded;
- the encoder (`cnf.rs`): `Encoder`, one variable per node, clauses from `sc_sat::gates`, and one replacement per node (`canon` follows them);
- structural hashing (`hash.rs`), local matching by truth tables and the bounds of it (`local.rs`), the candidate classes (`classes.rs`), the counterexample buffer (`rolling.rs`), the simulation on `sc-sim` (`sim.rs`) and the patterns (`patterns.rs`: `Patterns`, `patterns(seed, inputs, words)`, `keyed(seed, keys, words)`; the formula is `sc_sim::keyed_row`).

- Depends on `sc-api` (the diagnostics of a job error), `sc-kernel`, `sc-sat` and `sc-sim`. Never on `sc-bit`, `sc-word`, `sc-db` or a reader.
- Users: `sc-check`; `sc-equiv` (`src/cones/`); `sc-synth` for `linear`.
- Design page: `design/frontend-and-synthesis/equivalence.md` (self-check section).
- Test: `./dev cargo nextest run -p sc-prove`.

## Invariants

- The engine knows cones. No circuit type, name, clock, unknown value or diagnostic code comes in; the caller owns those.
- A verdict is about every value of the leaves. A budget stop is `Open`, never `Refuted`.
- Budgets count conflicts, never time.
- Every merge is a SAT proof (unsatisfiable, a hint included), equal truth tables over merged points, equal parities (with a rest that is a SAT proof), a word, or structural hashing (a gate whose normalised kind and fanins, read through their replacements, are those of another gate, or a one-level identity). Nothing else merges. A node is replaced only by an earlier node, and the first side is before the second, so the replacements stay acyclic.
- `Outcome::proof` holds every merge and every goal proved by a call, in order, and each rests on the steps before it only; `Proved { steps }` says how many a goal needs. `tests/it/steps.rs` is a checker that shares no code with the engine and repeats them; a new kind of merge adds its `Rule` there, and in `sc_equiv_cert::cones`, which repeats the proofs of the equivalence check. `tests/it/fuzz.rs` runs it over generated cones with budgets that run out, tiny tasks and errors that one assignment shows; a new option or budget joins its configurations.
- What finds adders and words (`adders.rs`, `Block::solve`, `Block::close`) is not trusted. A `WordProof` is made only after `prove_adders` proved every adder in it and `holds` found the sum 0 from the list alone. An adder rests on the carries before it in the list, never on itself or a later one; when one is refused, those after it are asked again. New rules for the choice of adders go into the search, never into these two.
- `WordProof::after` is the number of steps of the whole proof that the logic of the block was read through: those of the moment, or for `ReadAs::Given` those of the hashing before the sweep (`by_structure`). A block reads these merges only. The words of the carries inside a chain keep the `after` of the chain, although their steps come later. Words are in the first pass only, whose steps come first.
- The logic of the search (`Block::adders`) and the logic of the proof (`Reading`) can differ: in the first some nodes are apart that are one in the second. Every literal of a guess is read through `Reading` before it is asked, checked or put into a `WordProof`.
- `Logic` is closed under fanins and under the node that stands for a node; it asserts it.
- A block is bounded by conflicts, rewrites and terms (`BLOCK_*`). One that fails gives nothing but the pairs that it proved.
- A hint is a question, never a merge. A wrong hint costs its query.
- Classes are made only for the values that a gate of the second side in the sweep has. `Classes::refine` splits the nodes of the second side still ahead in the round and the nodes the round will ask again; the class of any other node of the second side is stale and never read.
- A leaf that only the second side reads is in no class (`marks`): it stands for itself only.
- Decisions: before each call the solver may decide only on the variables of the cones of the two literals (`Miter::call`, `SatSolver::restrict_decisions`). A node that was replaced keeps its old variable, which stays assigned only because `tie` added the two clauses of the equality before the alias; the note on `tie` lists the sites, and the solver cannot check it.
- A satisfiable answer is not replayed here. The caller replays a `Refuted` on its own circuit.
- The search reads the logic in three ways in turn (`ReadAs`), the next one when no word is found. What helps one kind of word can hide another one, so `Adders::with` has the rules for rows with a common sign for the last way only.
- `SharedOpts::carries` is off by default: a wide word has hundreds of carries, each a task of its own, and `sc-check` charges its job for them.
- The tasks of `prove_shared` are cut by the cone, the options and the rounds before, never by the thread count; a task reads the state of the round start only; the commit is serial in task order. One solver and one `Job::child` a task, with the work that is left at the start of the round; a task asks one pair at least, so every round gets on. One allowance for the run: a wave of calls starts only when the full budget of each fits in what is left. `tests/it/shared.rs` compares 1, 2 and 8 threads.
- A task never holds a table of the size of the whole cone but the pooled one from nodes to its own nodes (4 bytes a node for each thread), which it clears by what it touched. The counterexamples of a round are packed into 64 words in task order after every few tasks (`Run::run`), never kept for each task until the commit.
- Determinism: patterns come from the seed, classes and queries go in the order of the nodes, ordered maps only, one solver a task. A caller that runs tasks in parallel uses one solver and one `Job::child` for each.
- Scale: every table is sized by the cone. The caller sizes the cone by what it asks.

## Recurring mistakes

- Two gates that agree on every pattern can differ on one assignment: the two top bits of a signed product do. A fact by values is a guess. By the range of a word a carry of a netlist can also really be one of its own inputs, or two top bits one function; `tests/it/netlists.rs` has such multipliers.
- The order of the nodes of a `Cone` is the order of the sweep. A caller that changes it changes the merges and the conflicts.
- Do not add a goal kind for one caller's bookkeeping. A goal is a claim about literals.
