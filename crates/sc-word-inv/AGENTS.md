# sc-word-inv

## Purpose

Layer 3, see `xtask/layers.toml`. Inductive invariants of the control state of a Word IR module: a model checker (rIC3, untrusted) finds them, Lean checks them. Codes `WIV0001` to `WIV0099` (`src/codes.rs`). The command is `cargo xtask word-inv` (`xtask-stack/src/word_inv.rs`).

## Chain

1. `model::build(ir, spec)`: `sc_equiv_word::to_model`, the one-clock encoding of `sc-equiv-model` (`Encoding::Two`, free values are AIG inputs) and an extra latch `first` (1 in step 0 only). The property is either an output port `p` of the top (`Property::Port`; each bit gives a bad `!first & !p`) or a monitor (below). The reset port, if any, is held active in step 0 (`first | rst`). Every register starts free in step 0.
2. `ric3::run`: `$SC_RIC3/bin/ric3 check model.aig --cert cert.aig --ui false ic3`. The answer is the last line of standard output (`UNSAT`, `SAT`, `UNKNOWN`). `SAT` leaves a witness in `cert.aig`.
3. `invariant::from_certificate`: the certificate is a certifaiger witness (latches mapped to model latches by `MAPPING` comment, else `=n` symbols, else by position; the properties are the lemmas, bad literals that must be 0). The invariant is the conjunction of the negated lemmas over the mapped latches, with `first` read as 0. A lemma that reads an input or a latch that is no state bit is refused (`WIV0004`).
4. `lean::theorems`: a Lean predicate `ScInv.inv` over the bits of the state (`s.<path>.getLsbD k`) and the theorems `inv_base`, `inv_ind`, `inv_safe` (each `simp only [sc_ops, <module>.next, <module>.outputs ...]` then `bv_decide`), the inductive `Reach` (first step with the reset held) and `reach_safe`. Lean accepting the file is the proof; nothing else is trusted. `#print axioms` shows `Lean.ofReduceBool` from `bv_decide`.
5. `lake::Package`: copies `crates/sc-word-lean/lean` to a build folder and runs `lake build` and `lake env lean`.

## Monitor: properties and assumptions over the unmodified design

`Property::Module` (command: `--monitor FILE --monitor-top NAME`) names a separate Word IR module, written by hand or from a small SystemVerilog file through the frontend (a port name with `:` or `[` needs an escaped identifier there). It is a combinational predicate; no register, latch or memory (`WIV0008`). It is encoded with the same AIG builder (`ClockSpec::None`), its input ports bound to the literals of the design, so the design is not changed and needs no probe port (the frontend refuses hierarchical references).

An input port of the monitor is bound by its name (`src/monitor.rs`):

- `reg:<path>`: a register of the flattened design: the instance names from the top joined by `.`, a `.` and the name of the register as written in the Word IR text with its declared range (`reg:fifo_i.valid_q[2:0]`, `reg:rdata_q[1][31:0]`, at the top `reg:count_q[3:0]`). This is `RegLeaf::instance` and `RegLeaf::name` of `sc_word_lean::layout`; the Lean path (`s.inst_fifo_i.valid_q`) is derived from the same entry.
- `reg:<path>#<row>`: row `row` of a `memory` op.
- `in:<port>` and `out:<port>`: an input or output port of the top, its value in the current step (the reset port reads as the raw port from step 1 on). The clock has no value.
- each followed by an optional `@<hi>:<lo>` or `@<bit>` (bit 0 least significant); no range means all bits. The width of the monitor port must equal the number of bits selected.

An output whose name starts with `assume_` is an assumption; every other output is a property, all ones. Errors: `WIV0006` (not of that form, nothing of that name, an ambiguous path, bits past the end, the clock), `WIV0007` (width), `WIV0008` (state), `WIV0009` (no property), `WIV0010` (a module of the monitor has the name of a design module; both go into one Lean file). The free values of the monitor are inputs of the AIG, and `g` in Lean.

Example (`ibex_prefetch_buffer` as the top, no patch):

```
sc.word 1
module "mon" {
  %0 = input "reg:rdata_outstanding_q[1:0]" : i2
  %1 = input "in:instr_rvalid_i" : i1
  ...
  output "assume_rvalid_only_if_outstanding" %n   // rvalid -> outstanding != 0
  output "outstanding_thermometer" %m             // a property
}
```

Assumptions. The AIG has a latch `ok` (init 1, next `ok & (first | a)`, `a` the conjunction of all assumption bits in the current step) and the bad `!first & ok & a & !p`: the property is checked in a step after one or more steps, when every step so far (the first, with the reset, excepted) met the assumptions, and the assumptions of the step itself hold. rIC3 needs no constraint support. The certificate may read `ok`; it is read as 1 (`Reach` holds only such states), like `first` as 0. The Lean statements (`src/lean.rs`), with `g : Mon.Free` the free values of the monitor:

- `asm i s f g : Bool`: every `assume_*` output of `mon_out i s f g` is all ones; `prp i s f g : Bool`: every other output is all ones; `mon_in` builds the inputs of the monitor from `s.<path>` (`BitVec.extractLsb'`), `i.<field>` and `(Top.outputs i s f).<field>`.
- `inv_base i s f (hr : reset active) : inv (next i s f) = true` (the first step has no assumption).
- `inv_ind i s f g (ha : asm i s f g = true) (h : inv s = true) : inv (next i s f) = true`.
- `inv_safe i s f g (ha) (h : inv s = true) : prp i s f g = true`.
- `Reach.init i s f (hr)`, `Reach.step i s f g (ha) : Reach s -> Reach (next i s f)`; `reach_safe (h : Reach s) i f g (ha : asm i s f g = true) : prp i s f g = true`.

So the theorem says: in every state reached by steps whose assumptions held, every input that meets the assumptions meets the properties. An assumption that is never satisfiable proves anything (as any assumption does); it is the user's statement.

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
- Monitor tests (`tests/it/monitor.rs`: binding errors, no tools; `real.rs`: a monitor over the FIFO registers, an assumption that is needed, a wrong binding that gives a counterexample, and Lean refusing the step theorem without the assumption).
- `flows/` holds the Ibex flows: the unmodified Ibex source as the design, a monitor file, and the flow that writes the Word IR text (see the header of each).
