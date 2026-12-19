# sc-word-inv

## Purpose

Layer 3, see `xtask/layers.toml`. Inductive invariants of the control state of a Word IR module: a model checker (rIC3, untrusted) finds them, Lean checks them. Codes `WIV0001` to `WIV0099` (`src/codes.rs`). The command is `cargo xtask word-inv` (`xtask-stack/src/word_inv.rs`).

## Chain

1. `model::build(ir, spec)`: `sc_equiv_word::to_model`, the one-clock encoding of `sc-equiv-model` (`Encoding::Two`, free values are AIG inputs) and an extra latch `first` (1 in step 0 only). The property is either an output port `p` of the top (`Property::Port`; each bit gives a bad `!first & !p`) or a monitor (below). The reset port, if any, is held active in step 0 (`first | rst`). Every register starts free in step 0.
2. `ric3::run`: `$SC_RIC3/bin/ric3 check model.aig --cert cert.aig --ui false ic3`. The answer is the last line of standard output (`UNSAT`, `SAT`, `UNKNOWN`). `SAT` leaves a witness in `cert.aig`.
3. `invariant::from_certificate`: the certificate is a certifaiger witness (latches mapped to model latches by `MAPPING` comment, else `=n` symbols, else by position; the properties are the lemmas, bad literals that must be 0). The invariant is the conjunction of the negated lemmas over the mapped latches, with `first` read as 0. A lemma that reads an input or a latch that is no state bit is refused (`WIV0004`).
4. `lean::theorems`: a Lean predicate `ScInv.inv` over the bits of the state (`s.<path>.getLsbD k`) and the theorems `inv_base`, `inv_ind`, `inv_safe` (each `simp only [sc_ops, <module>.next, <module>.outputs ...]` then `bv_decide`), the inductive `Reach` (first step with the reset held) and `reach_safe`. Lean accepting the file is the proof; nothing else is trusted. `#print axioms` shows `Lean.ofReduceBool` from `bv_decide`.
5. `lake::Package`: copies `crates/sc-word-lean/lean` to a build folder and runs `lake build` and `lake env lean`.

## Monitors: properties, assumptions and environment state over the unmodified design

`Property::Monitors` (command: `--monitor FILE=MODULE`, repeatable) names Word IR modules, written by hand or by the frontend from a small SystemVerilog file (a port name with `:` or `[` needs an escaped identifier there; the frontend writes it with `\` escapes, which the binding drops). The design is not changed and needs no probe port (the frontend refuses hierarchical references). Details: `src/monitor.rs`.

- A monitor may have registers, latches and memories. They are clocked by an input port named like the clock port of the design (not bound), reset if at all by the design reset through a bound input (`in:rst_ni`; the value is the one the design sees, held active in step 0), or have no reset: free at the start, as every register of the design. They are part of the checked state: latches of the AIG and fields of the Lean state.
- Every other input port is bound by its name: `reg:<path>` (a register of the flattened design: instance names from the top joined by `.`, a `.`, the register name as the Word IR text spells it with its declared range, e.g. `reg:fifo_i.valid_q[2:0]`), `reg:<path>#<row>` (a memory row), `in:<port>` and `out:<port>` (a port of the top in the current step), `mon:<monitor>.<register>` (a whole register of the top module of a monitor, by module name and register name as in its text; any monitor, also the same). `@<hi>:<lo>` or `@<bit>` selects bits (not for `mon:`). The widths must agree. A monitor reads the pre-state of the step.
- An output named `assume_*` is an assumption, any other output is a property (all ones).
- Errors: `WIV0006` (binding), `WIV0007` (width), `WIV0009` (no property, or a monitor without output), `WIV0010` (module name of both design and monitors), `WIV0011` (composition).

Composition, in Word IR text (`resolve`): one module `sc_monitors` with the input `clk`, one input `b<k>` for each distinct bound range of the design, one instance `u_<monitor>` of each monitor and one output for each monitor output. A register that another monitor reads gets an extra output `sc_r<k>` on its module, in the text only. The composition is read and exported like any Word IR module: the AIG is `one_clock_shared` of it with `b<k>` bound to the literals of the design (latches of registers, the encoding of ports), the Lean side is its export (`Inputs`, `State`, `Free`, `outputs`, `next`).

Example (`ibex_prefetch_buffer` as the top, no patch): `flows/prefetch_mon.sv`.

Assumptions. The AIG has a latch `ok` (init 1, next `ok & (first | a)`, `a` the conjunction of all assumption bits in the current step) and the bad `!first & ok & a & !p`: the property is checked in a step after one or more steps, when every step so far (the first, with the reset, excepted) met the assumptions, and the assumptions of the step itself hold. rIC3 needs no constraint support. The certificate may read `ok`; it is read as 1 (`Reach` holds only such states), like `first` as 0. The assumptions read the pre-state of the step (design and monitors) and its inputs; nothing constrains the next state. The Lean statements (`src/lean.rs`), `St` the product of the design state `d` and the composition state `m`, `g : sc_monitors.Free` the free values of the monitors:

- `mon_in i d f` builds the inputs of the composition (`BitVec.extractLsb'` of `d.<path>`, `i.<field>`, `(Top.outputs i d f).<field>`); `step i s f g : St := { d := Top.next i s.d f, m := sc_monitors.next (mon_in i s.d f) s.m g }`; `asm i s f g : Bool`: every `assume_*` output is all ones; `prp i s f g : Bool`: every other output is all ones.
- `inv_base i s f g (hr : reset active) : inv (step i s f g) = true` (the first step has no assumption).
- `inv_ind i s f g (ha : asm i s f g = true) (h : inv s = true) : inv (step i s f g) = true`.
- `inv_safe i s f g (ha) (h : inv s = true) : prp i s f g = true`.
- `Reach.init i s f g (hr) : Reach (step i s f g)`, `Reach.step i s f g (ha) : Reach s -> Reach (step i s f g)`; `reach_safe (h : Reach s) i f g (ha : asm i s f g = true) : prp i s f g = true`.

So the theorem says: in every state reached by steps whose assumptions held, every input that meets the assumptions meets the properties. An assumption nobody can meet proves anything; it is the user's statement. A property that reads inputs makes the lemmas of rIC3 read them: they are closed by cofactoring (`MAX_INPUTS`, 2^k copies); `inv` is `noncomputable` so Lean does not compile it.

## Start convention (same on the Lean side)

- The AIG: all registers free in step 0, reset held active in step 0, properties checked from step 1. The Lean side: `Reach` has `init`: `Reach (next i s f)` for every `s`, `f` and every `i` that holds the reset active, and `step`. A state of the AIG in step `t >= 1` is a `Reach` state.
- The map from latches to Lean fields: `sc_word_lean::layout` lists the registers of the flattened design in the order of the model (registers of a module in op order, then its instances depth first; a memory is one entry for each row) with their Lean path and bit offset; `model::build` pairs them with `Encoded::regs` and refuses a count or width that differs (`WIV0002`). A wrong pairing can only make the Lean check fail.

## Rules

- rIC3 and the certificate are untrusted; the code here never decides. The theorems are what Lean checks.
- The reader of the certificate is the one of `sc-equiv-cert` (`aiger::read`).
- One model checker run and one Lean run for each property set; the cone of the lemmas is walked once with an explicit stack.

## Tests

- `nix develop -c cargo nextest run -p sc-word-inv`: the certificate reader on hand-written witnesses, and the Lean side with invariants written by hand (accept, a clause dropped, an invariant the reset does not establish). They need `lake` and `lean`.
- `SC_RIC3=<store path> nix develop -c cargo nextest run -p sc-word-inv --run-ignored all`: the chain with the real rIC3 on a counter, a two-entry FIFO, a chain of registers, a counter in an instance, and a false property (a witness, no theorem).
- Monitor tests (`tests/it/monitor.rs`: binding and composition errors, no tools; `real.rs`: a monitor over the FIFO registers, an assumption that is needed, monitor state (free constant, sticky flag with the design reset, a register read by another monitor), a wrong binding that gives a counterexample, and Lean refusing the step theorem without the assumption).
- `flows/` holds the Ibex flows: the unmodified Ibex source as the design, a monitor file, and the flow that writes the Word IR text (see the header of each).
