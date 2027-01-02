//! The diagnostic codes of this crate (`EQV0001` to `EQV0099`).

use craft_api::diag::{Code, CodeInfo};

/// Every output bit is proved equivalent.
pub const EQV0001: Code = Code::note("EQV0001");
/// An output bit differs.
pub const EQV0002: Code = Code::error("EQV0002");
/// An output bit has no reachable defined state.
pub const EQV0003: Code = Code::error("EQV0003");
/// Output bits are neither proved nor refuted.
pub const EQV0004: Code = Code::error("EQV0004");
/// The run refused its input.
pub const EQV0005: Code = Code::error("EQV0005");
/// The checker rejected the certificate of the search.
pub const EQV0006: Code = Code::error("EQV0006");
/// A trace of the search failed the trace check.
pub const EQV0007: Code = Code::error("EQV0007");
/// A tool cannot be found or identified.
pub const EQV0008: Code = Code::error("EQV0008");
/// A tool exited in a way the driver does not know.
pub const EQV0009: Code = Code::error("EQV0009");
/// The certificate checker was stopped at its time limit.
pub const EQV0010: Code = Code::warning("EQV0010");
/// An output bit is x in a large share of random simulation steps.
pub const EQV0011: Code = Code::warning("EQV0011");
/// The top has no output bit to compare.
pub const EQV0012: Code = Code::error("EQV0012");
/// A file of the run cannot be written.
pub const EQV0013: Code = Code::error("EQV0013");
// `EQV0014` (the output of a tool is not recognised) is retired and never reused: no run reads one.
/// A tool was stopped because the run was cancelled.
pub const EQV0015: Code = Code::warning("EQV0015");
/// A trace refutes its gold start, not the claim.
pub const EQV0016: Code = Code::note("EQV0016");
// `EQV0017` (a witness of the engine `ric3` failed the trace check) is retired and never reused: that
// engine is gone.
// `EQV0018` (the platform has no memory limit for a process tree) is retired and never reused: a run sets
// no such limit.
/// The certificate checker cannot read the files of the design.
pub const EQV0019: Code = Code::error("EQV0019");
/// The hang guard of the run stopped a search.
pub const EQV0020: Code = Code::warning("EQV0020");
/// A search used its work budget.
pub const EQV0021: Code = Code::note("EQV0021");
/// A call of a search used its conflict limit.
pub const EQV0022: Code = Code::note("EQV0022");
/// The output folder `equiv/` holds files the run did not write.
pub const EQV0023: Code = Code::error("EQV0023");
// `EQV0024` (a two-state obligation is undecided) is retired and never reused: the x
// obligations are gone.
// `EQV0025` (a side condition of gold is undecided) is retired and never reused: no reader makes one.
/// The record file of `record` has no valid header and is ignored.
pub const EQV0026: Code = Code::warning("EQV0026");
/// Lines of the record file of `record` are ignored.
pub const EQV0027: Code = Code::note("EQV0027");
/// Input ports are held constant in the run.
pub const EQV0028: Code = Code::note("EQV0028");
/// Outputs of impl only are left out of the comparison.
pub const EQV0029: Code = Code::note("EQV0029");
/// Inputs of impl only are free and no compared output depends on them.
pub const EQV0030: Code = Code::note("EQV0030");
// `EQV0031` (a file of `equiv.sweep_log` cannot be written) is retired and never reused: that log is
// gone.

// `EQV0032` (equivalent without a checked certificate) is retired and never reused: every engine has a
// certificate.
/// Points of the check of one cone at a time are not proved.
pub const EQV0033: Code = Code::note("EQV0033");
/// The set of points of the check of one cone at a time is not complete.
pub const EQV0034: Code = Code::error("EQV0034");
/// Gold register bits without an entry in the register map are read.
pub const EQV0035: Code = Code::note("EQV0035");
/// A defined bit of gold changes with the value of an undefined bit.
pub const EQV0036: Code = Code::error("EQV0036");
/// An input file changed during the run.
pub const EQV0037: Code = Code::error("EQV0037");
/// The state and the inputs for which a claim fails, when no trace shows a difference.
pub const EQV0038: Code = Code::note("EQV0038");
/// Entries of the record or names of registers that the register map leaves out.
pub const EQV0039: Code = Code::note("EQV0039");
/// The clock edges of a run with a list of clocks.
pub const EQV0040: Code = Code::note("EQV0040");
/// The edges that each of several clocks needs in the reset phase.
pub const EQV0041: Code = Code::note("EQV0041");
/// Library cells that cannot change a logic value are left out.
pub const EQV0042: Code = Code::note("EQV0042");
/// The run directory holds a file of another owner under a name that the run writes.
pub const EQV0043: Code = Code::error("EQV0043");
/// The clocks that both designs make.
pub const EQV0044: Code = Code::note("EQV0044");
/// A made clock without a partner in the other design.
pub const EQV0045: Code = Code::warning("EQV0045");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0001,
        summary: "equivalent",
        explanation: "Every output bit is proved equivalent: an accepted certificate covers \
                      the bit and a checked trace covers its cover target. Nothing to fix. \
                      Severity: note.",
    },
    CodeInfo {
        code: EQV0002,
        summary: "an output bit differs",
        explanation: "An output bit of the implementation differs from gold in a state \
                      where gold is defined. The message names the bits that differ. \
                      Fix the implementation or the gold source. Severity: error.",
    },
    CodeInfo {
        code: EQV0003,
        summary: "an output bit is vacuous",
        explanation: "An output bit has no reachable defined state: its cover target is \
                      proved unreachable, so gold is x in every reachable state and the \
                      comparison says nothing. The message names the bit. Check the reset \
                      and the initial values of gold. Severity: error.",
    },
    CodeInfo {
        code: EQV0004,
        summary: "output bits are undecided",
        explanation: "When the run ended, some output bits are undecided: a bit has no \
                      accepted certificate, or it is proved but its cover target is open. \
                      For example a budget ran out or a result was not certified. The \
                      message names each undecided bit with its reason. Raise the budget \
                      or simplify the design. Severity: error.",
    },
    CodeInfo {
        code: EQV0005,
        summary: "the run refused its input",
        explanation: "The run did not start the search because an input is not supported. \
                      The refusal diagnostics that come with it name the reason. Fix the \
                      input the refusal names. Severity: error.",
    },
    CodeInfo {
        code: EQV0006,
        summary: "certificate rejected",
        explanation: "The certificate checker rejected the certificate of the search: a \
                      check failed, or the checker refused to read the witness. The \
                      message names the checks or gives the message of the checker. This \
                      is an internal error, never a difference in the design. Report it \
                      with the run directory. Severity: error.",
    },
    CodeInfo {
        code: EQV0007,
        summary: "trace not confirmed",
        explanation: "A trace from the search failed the trace check. This is an internal \
                      error, never a difference in the design. Report it with the run \
                      directory. Severity: error.",
    },
    CodeInfo {
        code: EQV0008,
        summary: "tool unavailable",
        explanation: "The runner cannot find a tool, or cannot identify it (version or \
                      hash). The message names the tool and the path searched. Install the \
                      pinned tool or fix its path. Severity: error.",
    },
    CodeInfo {
        code: EQV0009,
        summary: "tool failed",
        explanation: "A tool exited in a way the driver does not know: an exit code or a \
                      signal outside its documented set. The message names the tool and \
                      the exit. Severity: error.",
    },
    CodeInfo {
        code: EQV0010,
        summary: "tool limit",
        explanation: "The certificate checker was stopped at its time limit, the hang guard \
                      `equiv.time_s` (no budget). The bits that it did not accept are \
                      undecided. Severity: warning.",
    },
    CodeInfo {
        code: EQV0011,
        summary: "high x rate",
        explanation: "An output bit of gold is x after reset in a share of random \
                      simulation steps above the knob. The simulation is untrusted: this is \
                      a hint, not a verdict. Check the reset and the initial values of the \
                      design. Severity: warning.",
    },
    CodeInfo {
        code: EQV0012,
        summary: "no output bits",
        explanation: "The top module has no output bit to compare, so there is nothing to \
                      prove. Add an output port or name another top. Severity: error.",
    },
    CodeInfo {
        code: EQV0013,
        summary: "run file not written",
        explanation: "A file of the run directory, such as the checker log, cannot be \
                      written. The message names the file and the cause. Check the space \
                      and the permissions of the run directory. Severity: error.",
    },
    CodeInfo {
        code: EQV0015,
        summary: "tool cancelled",
        explanation: "A tool was stopped because the run was cancelled. Its result is not \
                      used and the outcome of the run may be undecided. Severity: warning.",
    },
    CodeInfo {
        code: EQV0016,
        summary: "only the gold start of a trace refuted",
        explanation: "A trace differs, but with the impl start and the inputs of the trace \
                      some gold start keeps every compared bit equal over its steps. The \
                      trace refutes its own gold start (a paired or a free one), not the claim \
                      that some gold start matches, so the bit stays undecided. The message \
                      names the bit. A register pair by name that does not hold, or a gold \
                      register that no name pairs, is the usual cause. Severity: note.",
    },
    CodeInfo {
        code: EQV0019,
        summary: "design not read by the certificate checker",
        explanation: "The certificate checker did not read `step.aig` or `step.claims`, the \
                      files that say what the claims are about. The message names the reason. This is an internal \
                      error of the writer, never a difference in the design. Report it \
                      with the run directory. Severity: error.",
    },
    CodeInfo {
        code: EQV0020,
        summary: "hang guard stopped a search",
        explanation: "The wall-clock guard `equiv.time_s` of the run passed and stopped a \
                      search of the run. The guard is there to end a hung run, it is no budget: \
                      the searches are bounded by conflicts and by `equiv.bmc_work`, which do \
                      not depend on the host. A run that reaches the guard has searched less than its work \
                      budgets allow and its undecided bits depend on the load of the host. \
                      Find why the run is slow (load, a search that does not progress) \
                      before raising the guard. Severity: warning.",
    },
    CodeInfo {
        code: EQV0021,
        summary: "search used its work budget",
        explanation: "A bounded search of the run (cover traces, the gold start check of a trace) \
                      used its work budget `equiv.bmc_work` and stopped. The stop point depends \
                      on the input and the budget only. The targets still open stay open. \
                      Raise the budget to search further. Severity: note.",
    },
    CodeInfo {
        code: EQV0022,
        summary: "search call used its conflict limit",
        explanation: "A solver call of a bounded search (cover traces, the gold start check \
                      of a trace) used its limit of conflicts and gave no \
                      answer. The search stops at that call: the targets still open stay \
                      open, they are neither proved nor refuted, and the traces found before \
                      it stay. The limit is 100,000 conflicts per call. The search did not \
                      finish, so its result is a lower bound of what is found. Severity: \
                      note.",
    },
    CodeInfo {
        code: EQV0023,
        summary: "output folder holds files of another owner",
        explanation: "The path `equiv` below the run directory exists and is not a folder this run may clear: it is a file, cannot be read, or is a folder that is not empty and \
                      carries no run marker (`.sc-equiv-run`), so a run did not create it. \
                      The run clears only a folder it created, so it deletes nothing and \
                      writes nothing. Choose another run directory, or move or remove \
                      `equiv` yourself. Severity: error.",
    },
    CodeInfo {
        code: EQV0026,
        summary: "the record file has no valid header",
        explanation: "The file named by `record` does not start with the line `equiv-record 1`, so it is not a record of this version and none of its lines is read. The run goes on without record candidates: the proof is not weaker, but the registers that synthesis removed are left to the simulation and the register pairing. Check that the file is the output of `io.write_equiv_record`. Severity: warning.",
    },
    CodeInfo {
        code: EQV0027,
        summary: "lines of the record file are ignored",
        explanation: "Lines of the file named by `record` were not used: a first word that is no kind (`const` or `merge`), a name that is no register bit name, or a value or word count that does not fit the kind. The other lines are read. The message gives the count of each reason, and the number of the first ignored line with its reason. An ignored line only costs a candidate, because every entry is proved like any other. Severity: note.",
    },
    CodeInfo {
        code: EQV0028,
        summary: "input ports held constant",
        explanation: "The run holds input ports at a constant in every step (`equiv.constants`), \
                      in the sides that have the port. A port that both sides have is held in \
                      both. The result holds under these values only. The message gives the \
                      count and each port with its value and its sides, in name order. Severity: note.",
    },
    CodeInfo {
        code: EQV0029,
        summary: "outputs of impl only are not compared",
        explanation: "The run leaves outputs out of the comparison \
                      (`equiv.ignore_outputs`). They are outputs that only the implementation \
                      has, such as a scan out. The message gives the count and the names, in \
                      name order. An output that both sides have is never left out. Severity: note.",
    },
    CodeInfo {
        code: EQV0030,
        summary: "inputs of impl only are free",
        explanation: "The implementation has inputs that gold does not have. No constant \
                      holds them and no compared output depends on them under the held \
                      inputs, so they are left free. The message gives the count and the \
                      names, in name order. Severity: note.",
    },
    CodeInfo {
        code: EQV0033,
        summary: "cones that are not proved",
        explanation: "Some claims of one step are not proved. The message \
                      gives the number for each cause and names first the claims that read no \
                      other register bit whose claim is not proved: look there. `fails` has a \
                      state in which the two sides differ, which may be out of reach; `open` \
                      used its budget, or a limit stopped the run before it had an answer; \
                      `base` holds for a step but not after the reset phase. \
                      An output bit is undecided when its cone rests on such a claim. \
                      `equiv/points.tsv` lists every claim with its register map entry and, for \
                      a failure, the values that show it. The usual causes are a register that \
                      no name pairs and a fact that holds in reachable states only. Severity: \
                      note.",
    },
    CodeInfo {
        code: EQV0034,
        summary: "the claims do not cover the design",
        explanation: "The second look at the list of claims found a bit \
                      of the design without its claim, or a claim about something else. Nothing \
                      is proved. This is an internal error, never a difference in the design. \
                      The message names the bit. Report it with the run directory. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0035,
        summary: "register bits without an entry in the register map",
        explanation: "The check found nothing in the netlist that stands for some \
                      register bits of gold which a cone reads: no name, no record and no \
                      sample gives an entry. The claims that read them were asked for every \
                      value of these bits, so a claim that is proved needs no entry. A claim \
                      that is not proved may miss one. The message gives the count and the \
                      first names. Severity: note.",
    },
    CodeInfo {
        code: EQV0036,
        summary: "an undefined bit reaches a defined one",
        explanation: "The check asks its claims for every value of each undefined bit of \
                      gold, and looks by simulation at those that it proves for chosen values \
                      only. A bit of gold that is defined changed with such a value, so the \
                      encoding of gold is wrong and no claim about it counts. This is an \
                      internal error, never a difference in the design. The message names the \
                      bits. Report it with the run directory. Severity: error.",
    },
    CodeInfo {
        code: EQV0037,
        summary: "an input changed during the run",
        explanation: "The run reads its inputs a second time to look for a \
                      difference or for bits that gold never defines. An input file was gone \
                      or had other content then, so the results would speak about two designs. \
                      Run the check again and leave the files alone. Severity: error.",
    },
    CodeInfo {
        code: EQV0038,
        summary: "the mismatch to look at first",
        explanation: "A claim of the check fails and no trace from reset shows a \
                      difference, so the output bits stay undecided. The message names one \
                      output, or one register bit with what stands for it in the netlist, whose \
                      claim fails, its value in gold and in the netlist, and the values of the \
                      registers and inputs that show it; all others that its logic reads are 0. \
                      When a run from reset made a register bit differ, the message says after \
                      how many steps: the netlist is wrong there or the register map is. Without \
                      such a run the state may be out of reach, and the netlist may be right. When \
                      no claim fails, the message names one that used its budget. Compare the \
                      logic of the named bit on both sides. Severity: note.",
    },
    CodeInfo {
        code: EQV0039,
        summary: "wrong entries that the register map leaves out",
        explanation: "The record of synthesis or the name of a register proposes what stands for \
                      a register bit of gold in the netlist, and the proposal is wrong: a run of \
                      gold from reset refutes the line, or more claims hold without it. The check \
                      ran again without it, so the verdict is that of a run that never had it. The \
                      message names the lines of the record and the register bits. Look for a \
                      stale record or a renamed register. Severity: note.",
    },
    CodeInfo {
        code: EQV0040,
        summary: "clock edges of the run",
        explanation: "The run has a list of clocks, from the constraints or from `equiv.clock`. \
                      The message names the edges that registers of the two designs use, and the \
                      ports of the list that clock nothing. With more than one edge the result \
                      holds for every order of them, also for several at once: no relation \
                      between the clocks is used. With one edge, a design with an asynchronous \
                      reset is compared between two edges too, and without one every step has the \
                      edge. Severity: note.",
    },
    CodeInfo {
        code: EQV0041,
        summary: "edges that each clock needs in the reset phase",
        explanation: "The run has several clocks. The result assumes that every clock has its edge \
                      at least `equiv.reset_steps` times while the resets are active, in any \
                      order. The message gives for each edge how often it has to come before the \
                      registers of the two designs agree. When a number is larger than \
                      `equiv.reset_steps`, the outputs that read such a register are undecided: \
                      set the knob to the largest one if the system resets that long. The \
                      message also counts the entries that no number of edges settles, for \
                      example a register that waits for one on another clock. Severity: note.",
    },
    CodeInfo {
        code: EQV0042,
        summary: "library cells left out of the check",
        explanation: "The run leaves out library cells that cannot change a logic value. \
                      `supply_only` is a cell without a signal pin (a tap, a filler, a decap), on \
                      either side. `inputs_only` is a cell whose signal pins are all inputs and \
                      that has no state (an antenna diode), in the implementation only: one that \
                      gold has under the same instance name is compared. The message gives the \
                      number of instances for each cell, with its side and kind. The result does \
                      not say that these cells are placed or connected right. Severity: note.",
    },
    CodeInfo {
        code: EQV0043,
        summary: "run directory holds a file of another owner",
        explanation: "The run directory has a file under a name that the run writes there \
                      (`bundle.json`, and `word.golden.txt` for the frontend check), and no folder \
                      `equiv` with the run marker (`.sc-equiv-run`), so no earlier run wrote the \
                      file. The run deletes nothing and writes nothing. Choose another run \
                      directory, or move or remove the file. Severity: error.",
    },
    CodeInfo {
        code: EQV0044,
        summary: "clocks that both designs make",
        explanation: "Logic, a register or a cell of the design makes a clock: a divider, a choice \
                      between clocks, an unusual gate. The message names those that both designs have. \
                      The check compares the value of each pair in every state and gives the two clocks \
                      the same edges. It is about settled values. A glitch of the logic of a clock is not \
                      seen. Severity: note.",
    },
    CodeInfo {
        code: EQV0045,
        summary: "made clock of one design only",
        explanation: "Logic, a register or a cell of one design makes a clock, and no made clock of the \
                      other design has a name in common with it or the same value in random states. A clock \
                      that reads the level of a clock port has no partner that reads other ones. The \
                      registers on such a clock have edges that no register of the other design has, so \
                      what reads them is undecided. A netlist that uses an enable in place of a \
                      divided clock is one case. The message names the clocks. Severity: warning.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::diag::Severity;

    #[test]
    fn codes_have_their_severity_sentence() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let id = c.code.as_str();
            assert!(c.code.is_valid(), "{id}");
            assert!(seen.insert(id.to_owned()), "{id} twice");
            let n: u32 = id.strip_prefix("EQV").unwrap().parse().unwrap();
            assert!((1..=99).contains(&n), "{id} outside EQV0001 to EQV0099");
            let word = match c.severity() {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Note => "note",
            };
            assert!(
                c.explanation.ends_with(&format!("Severity: {word}.")),
                "{id}: {}",
                c.explanation
            );
            assert!(!c.explanation.contains('\u{2014}'), "{id}");
        }
        assert_eq!(seen.len(), 38);
        let expected = [
            (EQV0001, Severity::Note),
            (EQV0002, Severity::Error),
            (EQV0003, Severity::Error),
            (EQV0004, Severity::Error),
            (EQV0005, Severity::Error),
            (EQV0006, Severity::Error),
            (EQV0007, Severity::Error),
            (EQV0008, Severity::Error),
            (EQV0009, Severity::Error),
            (EQV0010, Severity::Warning),
            (EQV0011, Severity::Warning),
            (EQV0012, Severity::Error),
            (EQV0013, Severity::Error),
            (EQV0015, Severity::Warning),
            (EQV0016, Severity::Note),
            (EQV0019, Severity::Error),
            (EQV0020, Severity::Warning),
            (EQV0021, Severity::Note),
            (EQV0022, Severity::Note),
            (EQV0023, Severity::Error),
            (EQV0026, Severity::Warning),
            (EQV0027, Severity::Note),
            (EQV0028, Severity::Note),
            (EQV0029, Severity::Note),
            (EQV0030, Severity::Note),
            (EQV0033, Severity::Note),
            (EQV0034, Severity::Error),
            (EQV0035, Severity::Note),
            (EQV0036, Severity::Error),
            (EQV0037, Severity::Error),
            (EQV0038, Severity::Note),
            (EQV0039, Severity::Note),
            (EQV0040, Severity::Note),
            (EQV0041, Severity::Note),
            (EQV0042, Severity::Note),
            (EQV0043, Severity::Error),
            (EQV0044, Severity::Note),
            (EQV0045, Severity::Warning),
        ];
        assert_eq!(expected.len(), CODES.len());
        for (code, sev) in expected {
            assert_eq!(code.severity(), Some(sev), "{}", code.as_str());
            let info = CODES.iter().find(|c| c.code == code).unwrap();
            assert_eq!(info.severity(), sev, "{}", code.as_str());
        }
    }
}
