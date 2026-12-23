//! The diagnostic codes of this crate (`EQV0001` to `EQV0099`).

use sc_api::diag::{Code, CodeInfo};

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
/// A tool was stopped at its time or memory limit.
pub const EQV0010: Code = Code::warning("EQV0010");
/// An output bit is x in a large share of random simulation steps.
pub const EQV0011: Code = Code::warning("EQV0011");
/// The top has no output bit to compare.
pub const EQV0012: Code = Code::error("EQV0012");
/// A file of the run cannot be written.
pub const EQV0013: Code = Code::error("EQV0013");
/// The output of a tool is not one the driver recognises.
pub const EQV0014: Code = Code::error("EQV0014");
/// A tool was stopped because the run was cancelled.
pub const EQV0015: Code = Code::warning("EQV0015");
/// A trace refutes its gold start, not the claim.
pub const EQV0016: Code = Code::note("EQV0016");
/// A witness of rIC3 failed the trace check.
pub const EQV0017: Code = Code::note("EQV0017");
/// The requested tree memory limit is not supported on this platform.
pub const EQV0018: Code = Code::error("EQV0018");
/// The own certificate checker cannot read the model.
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
/// A side condition of gold is neither proved nor refuted.
pub const EQV0025: Code = Code::error("EQV0025");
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
/// A file of the log of the sweep calls (`equiv.sweep_log`) cannot be written.
pub const EQV0031: Code = Code::warning("EQV0031");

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
        explanation: "A tool was stopped at its time or memory limit. The message names \
                      the tool and the limit. The result of the run may be undecided. \
                      The time limit of the certificate checker is the hang guard \
                      `equiv.time_s`, no budget; the time limit of rIC3 is a share of it. \
                      Raise the memory limit for a memory stop. Severity: warning.",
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
        code: EQV0014,
        summary: "tool output not recognised",
        explanation: "The output of a tool does not match what the driver expects from the \
                      pinned build: a run that exits normally without the accept pattern, \
                      an error line of another kind such as a missing input file, or output \
                      cut at its cap. The message names the cause and the stream. The \
                      driver never takes such a run as a pass. Report it with the run \
                      directory. Severity: error.",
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
        code: EQV0017,
        summary: "a witness of rIC3 not confirmed",
        explanation: "rIC3, an untrusted engine, answered that a bad is reachable, but its \
                      witness failed the trace check on the model file. The witness counts \
                      for nothing and the bit stays undecided unless the bounded search of the \
                      run finds a trace of its own. The message names the trace file and the \
                      reason. Severity: note.",
    },
    CodeInfo {
        code: EQV0018,
        summary: "tree memory limit unsupported",
        explanation: "The platform cannot enforce the requested process tree memory limit. \
                      Run the check on Linux. Severity: error.",
    },
    CodeInfo {
        code: EQV0019,
        summary: "model not read by the own checker",
        explanation: "The own certificate checker (`equiv.checker = own`) did not read the \
                      model of the certificate: it has a section the checker refuses \
                      (constraint, justice, fairness), a reset function, or it is not in the \
                      reencoded form. The message names the reason. This is an internal \
                      error of the model writer, never a difference in the design. Report it \
                      with the run directory. Severity: error.",
    },
    CodeInfo {
        code: EQV0020,
        summary: "hang guard stopped a search",
        explanation: "The wall-clock guard `equiv.time_s` of the run passed and stopped a \
                      search of the run (the induction or a bounded search). The guard is \
                      there to end a hung run, it is no budget: the searches are bounded by \
                      `equiv.induct_work` and `equiv.bmc_work`, which do not depend on the \
                      host. A run that reaches the guard has searched less than its work \
                      budgets allow and its undecided bits depend on the load of the host. \
                      Find why the run is slow (load, a search that does not progress) \
                      before raising the guard. Severity: warning.",
    },
    CodeInfo {
        code: EQV0021,
        summary: "search used its work budget",
        explanation: "A search of the run used its work budget (`equiv.induct_work` for an \
                      induction, `equiv.bmc_work` for a bounded search) and stopped. The \
                      stop point depends on the input and the budget only. An induction \
                      loop that stops gives no lemma and no proof (the lemmas and proofs \
                      of a finished first loop stay), a bounded search leaves its open \
                      targets open. Raise the budget to search further. \
                      Severity: note.",
    },
    CodeInfo {
        code: EQV0022,
        summary: "search call used its conflict limit",
        explanation: "A solver call of a bounded search (counterexamples, cover traces, the \
                      gold start check of a claim) used its limit of conflicts and gave no \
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
        code: EQV0025,
        summary: "a side condition is undecided",
        explanation: "A result of the run holds only while a side condition of gold never \
                      fires. The run neither proved this (no certificate covers the side \
                      condition) nor found a trace in which it fires, because a budget or a \
                      limit stopped the search. No output bit of the run counts as proved. \
                      The message names the side condition and the instance. Raise the work \
                      budget of the induction or of the bounded search. Severity: error.",
    },
    CodeInfo {
        code: EQV0026,
        summary: "the record file has no valid header",
        explanation: "The file named by `record` does not start with the line `equiv-record 1`, so it is not a record of this version and none of its lines is read. The run goes on without record candidates: the proof is not weaker, but the registers that synthesis removed are left to the simulation and the register pairing. Check that the file is the output of `io.write_equiv_record`. Severity: warning.",
    },
    CodeInfo {
        code: EQV0027,
        summary: "lines of the record file are ignored",
        explanation: "Lines of the file named by `record` were not used: a first word that is no kind (`const` or `merge`), a name that is no register bit name, or a value or word count that does not fit the kind. The other lines are read. The message gives the count of each reason. An ignored line only costs a candidate, because every entry is proved like any other. Severity: note.",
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
        code: EQV0031,
        summary: "sweep log not written",
        explanation: "A file of the log of the sweep calls, which the knob \
                      `equiv.sweep_log` asks for, cannot be made or written: the rows of the \
                      calls or a dump of a sweep. The message names the file and the cause. \
                      The log is a diagnostic: the run goes on with the same result and the \
                      log is incomplete. Check the folder and the space. Severity: warning.",
    },
    CodeInfo {
        code: EQV0033,
        summary: "cones that are not proved",
        explanation: "The engine `cones` did not prove some claims of one step. The message \
                      gives the number for each cause and names first the claims that read no \
                      other register bit whose claim is not proved: look there. `fails` has a \
                      state in which the two sides differ, which may be out of reach; `open` \
                      used its budget; `base` holds for a step but not after the reset phase. \
                      An output bit is undecided when its cone rests on such a claim. \
                      `equiv/points.tsv` lists every claim with its register map entry and, for \
                      a failure, the values that show it. The usual causes are a register that \
                      no name pairs and a fact that holds in reachable states only. Severity: \
                      note.",
    },
    CodeInfo {
        code: EQV0034,
        summary: "the claims do not cover the design",
        explanation: "The second look at the list of claims of the engine `cones` found a bit \
                      of the design without its claim, or a claim about something else. Nothing \
                      is proved. This is an internal error, never a difference in the design. \
                      The message names the bit. Report it with the run directory. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0035,
        summary: "register bits without an entry in the register map",
        explanation: "The engine `cones` found nothing in the netlist that stands for some \
                      register bits of gold which a cone reads: no name, no record and no \
                      sample gives an entry. The claims that read them were asked for every \
                      value of these bits, so a claim that is proved needs no entry. A claim \
                      that is not proved may miss one. The message gives the count and the \
                      first names. Severity: note.",
    },
    CodeInfo {
        code: EQV0036,
        summary: "an undefined bit reaches a defined one",
        explanation: "The engine `cones` asks its claims for every value of each undefined bit of \
                      gold, and looks by simulation at those that it proves for chosen values \
                      only. A bit of gold that is defined changed with such a value, so the \
                      encoding of gold is wrong and no claim about it counts. This is an \
                      internal error, never a difference in the design. The message names the \
                      bits. Report it with the run directory. Severity: error.",
    },
    CodeInfo {
        code: EQV0037,
        summary: "an input changed during the run",
        explanation: "The engine `cones` reads its inputs a second time to look for a \
                      difference or for bits that gold never defines. An input file was gone \
                      or had other content then, so the results would speak about two designs. \
                      Run the check again and leave the files alone. Severity: error.",
    },
    CodeInfo {
        code: EQV0038,
        summary: "the mismatch to look at first",
        explanation: "A claim of the engine `cones` fails and no trace from reset shows a \
                      difference, so the output bits stay undecided. The message names one \
                      register bit or output whose claim fails, its value in gold and in the \
                      netlist, and the registers and inputs at 1 that show it; all others that \
                      its logic reads are 0. When a run from reset made a register bit differ, \
                      the message says after how many steps: the netlist is wrong there or the \
                      register map is. Without such a run the state may be out of reach, and \
                      the netlist may be right. Compare the logic of the named bit on both \
                      sides. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::diag::Severity;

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
        assert_eq!(seen.len(), 36);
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
            (EQV0014, Severity::Error),
            (EQV0015, Severity::Warning),
            (EQV0016, Severity::Note),
            (EQV0017, Severity::Note),
            (EQV0018, Severity::Error),
            (EQV0019, Severity::Error),
            (EQV0020, Severity::Warning),
            (EQV0021, Severity::Note),
            (EQV0022, Severity::Note),
            (EQV0023, Severity::Error),
            (EQV0025, Severity::Error),
            (EQV0026, Severity::Warning),
            (EQV0027, Severity::Note),
            (EQV0028, Severity::Note),
            (EQV0029, Severity::Note),
            (EQV0030, Severity::Note),
            (EQV0031, Severity::Warning),
            (EQV0033, Severity::Note),
            (EQV0034, Severity::Error),
            (EQV0035, Severity::Note),
            (EQV0036, Severity::Error),
            (EQV0037, Severity::Error),
            (EQV0038, Severity::Note),
        ];
        assert_eq!(expected.len(), CODES.len());
        for (code, sev) in expected {
            assert_eq!(code.severity(), Some(sev), "{}", code.as_str());
            let info = CODES.iter().find(|c| c.code == code).unwrap();
            assert_eq!(info.severity(), sev, "{}", code.as_str());
        }
    }
}
