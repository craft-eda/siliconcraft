//! The pass tests on IR text: one test for each case file under `tests/passes/`, named by its
//! path (`datatest-stable`, its own process because of the harness). Page "Writing pass tests".
//!
//! A case file (`.sw` for the Word IR, `.sb` for the Bit IR, `.sn` for a netlist) holds a `RUN:` line, the input text
//! and `CHECK` lines (`craft-lit`). A `.sw` case whose `RUN:` line has `lower` runs across IRs
//! (`sc_synth::host::run_text`, with the sky130 library set, built only for a case that needs
//! it) and prints the Bit IR; a `.sb` case with `clock_gating` runs with the same library set, and
//! one with `techmap` maps the Bit IR to a netlist of that library set (`run_techmap`) and prints
//! its Verilog with the notes of the mapping as `// SYNxxxx:` lines.
//! The runner
//!
//! 1. reads the input and runs the pipeline of the `RUN:` line (`sc_synth::host`, through the
//!    runner of `craft-pass` with its self-check);
//! 2. checks the printed result against the `CHECK` lines, or, with `EXPECT-DIAG:`, the code of
//!    the failure;
//! 3. checks the function of the result against the input: the reference evaluator
//!    (`craft_word::Evaluator`, `refines`; every free value an input) for the Word IR, exhaustive
//!    up to 20 free bits and a SAT proof on the lowered circuits above; for `lower`, the
//!    simulation of the Bit IR on every input pattern (at most 20 input bits) against the
//!    evaluator on the care bits, paired by port name (a module with state, an instance or a
//!    tri-state driver is left to the self-check of the pass and the `CHECK` lines);
//!    `sc-check` on the cut of each module for the Bit IR (for `clock_gating` without the clock,
//!    enable and gate pins, which the pass changes by design: the ports and the data and reset
//!    pins of the registers are compared, and the pass proves its own enables in its
//!    self-check); for a netlist, every load that read a constant is on the
//!    output of a tie cell of that constant (read from the Liberty function) and no constant
//!    net keeps a load;
//! 4. runs each `MUTATE:` line: the pipeline with that test-only fault must fail, by an error of
//!    the pass or its self-check, by a `CHECK` line, or by the function check.
//!
//! `SC_BLESS=1` writes the `CHECK` lines of the current output into the file (for review).
//!
//! The checks (the function checks and the failure shapes) are in `shared/case_checks.rs`, which the
//! case binary of `sc-cmd-synth` includes too.

#![allow(
    dead_code,
    reason = "the checks are shared with the case binary of `sc-cmd-synth`"
)]

#[path = "shared/case_checks.rs"]
mod case_checks;
#[path = "shared/sdc.rs"]
mod sdc;

use case_checks::{
    bit_same_function, failure, has_pass, hier_same_function, inline_same_function, lib_set,
    lower_same_function, netlist_same_function, read_failure, word_same_function,
};
use std::fmt::Write as _;

use craft_lit::{Case, Failure, Outcome, run_case};
use datatest_stable::Utf8Path;
use sc_libbuild::netlist_text::NetlistText;
use sc_synth::host::{
    BitText, IrText, Mutation, WordText, run_netlist, run_techmap_with, run_text, run_word,
};
use sc_synth::legalize_dff::unfolded;

/// The mutation named by a `MUTATE:` line.
fn mutation(name: Option<&str>) -> Result<Option<Mutation>, Failure> {
    name.map(Mutation::parse).transpose().map_err(|d| Failure {
        bad_request: true,
        ..failure(&d)
    })
}

fn lower_run(case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let mutation = mutation(name)?;
    let before = WordText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let text = WordText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let made = run_text(IrText::Word(text), &case.run, mutation, Some(lib_set()))
        .map_err(|d| failure(&d))?;
    let function = match &made {
        IrText::Bit(b) => lower_same_function(&before.ir, &b.ir),
        IrText::Word(w) => word_same_function(&before.ir, &w.ir),
    };
    Ok(Outcome {
        function,
        printed: made.print(),
        reference: Ok(()),
    })
}

fn word_run(case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    if has_pass(&case.run, "lower") {
        return lower_run(case, name);
    }
    let mutation = mutation(name)?;
    let before = WordText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let mut text = WordText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    run_word(&mut text, &case.run, mutation).map_err(|d| failure(&d))?;
    Ok(Outcome {
        function: word_same_function(&before.ir, &text.ir),
        printed: text.print_with_records(),
        reference: Ok(()),
    })
}

// ---- the Bit IR -------------------------------------------------------------------------------

/// The points of `c` whose key is also a key of `other`.
/// the mapping as comment lines (`// SYN0421: ...`), so a `CHECK` line can name a note.
fn techmap_run(case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let fault = match mutation(name)? {
        None => None,
        Some(Mutation::Techmap(f)) => Some(f),
        Some(other) => {
            return Err(Failure {
                code: String::new(),
                message: format!("`{}` is no fault of techmap", other.name()),
                bad_request: true,
            });
        }
    };
    let text = BitText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let made = run_techmap_with(&text, &case.run, lib_set(), fault).map_err(|d| failure(&d))?;
    let verilog = sc_io::verilog::write(&made.db.snapshot().design).map_err(|d| failure(&d))?;
    let mut printed = format!("sc.netlist 1\n{verilog}");
    for n in &made.notes {
        let _ = writeln!(
            printed,
            "// {}: {}",
            n.code().as_str(),
            n.message.replace('\n', " ")
        );
    }
    // After the notes, so that a case may name the notes right after its netlist.
    let _ = writeln!(printed, "// exact passes: {}", made.exact_passes);
    // The function check of a map is the read-back proof of the pass, which runs in every case
    // (`run.self_check`): a netlist that differs from the Bit IR is an error before this point.
    Ok(Outcome {
        function: Ok(()),
        printed,
        reference: Ok(()),
    })
}

fn bit_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    if has_pass(&case.run, "techmap") {
        return techmap_run(case, name);
    }
    let mutation = mutation(name)?;
    let before = BitText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let mut text = BitText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    if let Some((body, f)) = sdc::case_sdc(path, case)? {
        for (file, mode, cmds) in sdc::read_modes(&body, &f).map_err(|d| failure(&d))? {
            text.add_constraints(&file, &mode, cmds)
                .map_err(|d| failure(&d))?;
        }
    }
    let gating = has_pass(&case.run, "clock_gating");
    let legalize = has_pass(&case.run, "legalize_dff");
    let inline = has_pass(&case.run, "inline");
    // A pass that names pins (`pins=[..]`) needs the library for the buffer of a pin.
    let pinned = case.run.contains("pins=");
    let libs = (gating
        || legalize
        || inline
        || pinned
        || has_pass(&case.run, "logic_opt")
        || case.input.contains(" lib "))
    .then(lib_set);
    let IrText::Bit(text) =
        run_text(IrText::Bit(text), &case.run, mutation, libs).map_err(|d| failure(&d))?
    else {
        return Err(Failure {
            code: String::new(),
            message: "a Bit IR case must end on the Bit IR".to_owned(),
            bad_request: true,
        });
    };
    // The function check lays the module out as one body, which refuses a tri-state port: a case
    // with one (it reads a value only through that port) is checked by its `CHECK` lines.
    let tri_state = case.input.contains("\ntri \"") || case.input.contains("\n  tri \"");
    // The module-wise function check cuts a module with live instances at ports it cannot add:
    // a gating case with a module instance is checked by its `CHECK` lines.
    let gated_hierarchy = gating && case.input.contains(" = inst \"");
    Ok(Outcome {
        function: if tri_state || gated_hierarchy {
            Ok(())
        } else if inline && !case.run.contains("blocks=") {
            // The inline makes one module of the tree: it is compared with the plain copy. With
            // blocks it keeps their instances, so the tree is compared below.
            inline_same_function(&before.ir, &text.ir)
        } else if has_pass(&case.run, "port_constants")
            || has_pass(&case.run, "dce")
            || (inline && case.run.contains("blocks="))
        {
            // The pass changes the modules of the tree, not what the tree computes: both sides
            // are compared as one module each.
            hier_same_function(&before.ir, &text.ir)
        } else if legalize {
            // The pass moves controls between the pins of a flop and its data: the next state of
            // each flop is what is compared.
            unfolded(&before.ir)
                .and_then(|b| unfolded(&text.ir).map(|a| (b, a)))
                .map_err(|d| format!("{d:?}"))
                .and_then(|(b, a)| bit_same_function(&b, &a, gating))
        } else {
            bit_same_function(&before.ir, &text.ir, gating)
        },
        printed: text.print(),
        reference: Ok(()),
    })
}

// ---- the netlist ------------------------------------------------------------------------------

/// The constant that the output pin `pin` of the cell `master` gives, from its Liberty function.
fn netlist_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let mutation = mutation(name)?;
    let base = path.parent().map_or_else(
        || std::path::PathBuf::from("."),
        |p| p.as_std_path().to_path_buf(),
    );
    // A text with library lines reads its own files; one without them is a text of the sky130
    // library set (cells by name, as the Bit IR cases map to them).
    let read = || {
        if case.input.lines().any(|l| l.starts_with("liberty ")) {
            NetlistText::read(&case.input, path.as_str(), &base)
        } else {
            NetlistText::read_with_libs(&case.input, path.as_str(), lib_set().as_ref().clone())
        }
    };
    let before = read().map_err(|d| read_failure(&d))?;
    let mut text = read().map_err(|d| read_failure(&d))?;
    // `block=<module>` words after the pipeline mark modules as blocks (`design.block`).
    let pipeline = case.run.split(" block=").next().unwrap_or(&case.run);
    for name in case
        .run
        .split_whitespace()
        .filter_map(|w| w.strip_prefix("block="))
    {
        let mut t = text.db_mut().begin();
        craft_db::set_block(&mut t, name)
            .map_err(|e| failure(&craft_api::diag::Diagnostic::from(e)))?;
        let _ = t.commit("block");
    }
    run_netlist(text.db_mut(), pipeline, mutation).map_err(|d| failure(&d))?;
    // The function check of `insert_ties` is the tie rule. `scan` changes what the netlist does
    // in test mode only: its rule check before the insertion and the `CHECK` lines guard it, and
    // `synth.check` reads the netlist in functional mode (`tests/it/scan_check.rs`).
    let function = if has_pass(&case.run, "scan") {
        Ok(())
    } else {
        netlist_same_function(&before, &text)
    };
    Ok(Outcome {
        function,
        printed: text.print().map_err(|d| failure(&d))?,
        reference: Ok(()),
    })
}

// ---- the runner -------------------------------------------------------------------------------

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature the datatest harness calls"
)]
fn word_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &word_run)?)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature the datatest harness calls"
)]
fn bit_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &|c, m| bit_run(path, c, m))?)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature the datatest harness calls"
)]
fn netlist_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &|c, m| {
        netlist_run(path, c, m)
    })?)
}

datatest_stable::harness! {
    { test = word_case, root = "tests/passes", pattern = r"^.*\.sw$" },
    { test = bit_case, root = "tests/passes", pattern = r"^.*\.sb$" },
    { test = netlist_case, root = "tests/passes", pattern = r"^.*\.sn$" },
}
