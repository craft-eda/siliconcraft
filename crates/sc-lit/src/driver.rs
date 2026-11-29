//! The driver of one case, the same for every IR text form.
//!
//! A crate that tests passes writes one function, [`Run`]: given a [`Case`] and an optional
//! mutation name it reads the input text, runs the pipeline, prints the result and checks it
//! (the function against the input, and the recorded reference when the case has one). The
//! driver does the rest: `EXPECT-DIAG`, the `CHECK` lines, blessing, and the mutation rule.

use crate::{Case, bless};

/// What one run of a case gave.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// The printed result.
    pub printed: String,
    /// The function check of the result against the input.
    pub function: Result<(), String>,
    /// The comparison with the recorded reference of `EXPECT-REF:`; `Ok` when there is none.
    pub reference: Result<(), String>,
}

/// A run that failed before it had a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The diagnostic code of the failure, matched by `EXPECT-DIAG:`.
    pub code: String,
    /// The message.
    pub message: String,
    /// True when the request itself is wrong (a mutation name that does not exist): the case
    /// fails, and the failure does not count as a detection of a fault.
    pub bad_request: bool,
}

/// The function of a crate that runs a case: the case and the name of the mutation, if any.
pub type Run<'a> = &'a dyn Fn(&Case, Option<&str>) -> Result<Outcome, Failure>;

fn bless_wanted() -> bool {
    std::env::var_os("SC_BLESS").is_some_and(|v| v == "1")
}

/// Runs the case file `text` that was read from `path` (named in the messages). With
/// `SC_BLESS=1` the file is rewritten with the `CHECK` lines of the output.
///
/// # Errors
/// The first thing that is wrong, as a message with the file name.
pub fn run_case(path: &str, text: &str, run: Run<'_>) -> Result<(), String> {
    let case = Case::parse(text).map_err(|e| format!("{path}: {e}"))?;
    let result = run(&case, None);
    if let Some(code) = &case.expect_diag {
        return match result {
            Err(f) if &f.code == code => Ok(()),
            Err(f) => Err(format!(
                "{path}: expected {code}, got {}: {}",
                f.code, f.message
            )),
            Ok(_) => Err(format!("{path}: expected {code}, the run succeeded")),
        };
    }
    let o = result.map_err(|f| format!("{path}: the run failed:\n{}: {}", f.code, f.message))?;
    if bless_wanted() {
        std::fs::write(path, bless(text, &o.printed)).map_err(|e| format!("{path}: {e}"))?;
    } else {
        if case.checks.is_empty() {
            return Err(format!("{path}: no CHECK line (SC_BLESS=1 writes them)"));
        }
        case.check(&o.printed)
            .map_err(|m| format!("{path}: {m}\nthe output was:\n{}", o.printed))?;
    }
    o.function
        .map_err(|m| format!("{path}: the result does not keep the function: {m}"))?;
    o.reference
        .map_err(|m| format!("{path}: the result differs from the recorded reference: {m}"))?;
    for name in &case.mutate {
        let detected = match run(&case, Some(name)) {
            Err(f) if f.bad_request => return Err(format!("{path}: {}", f.message)),
            Err(_) => true,
            Ok(m) => case.check(&m.printed).is_err() || m.function.is_err() || m.reference.is_err(),
        };
        if !detected {
            return Err(format!(
                "{path}: the mutation `{name}` is not detected: the case cannot fail"
            ));
        }
    }
    Ok(())
}
