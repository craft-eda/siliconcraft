//! The reader of the `# SDC: <file>` sidecar of a pass case, one copy for the case binaries
//! that have one (`sc-synth` `tests/passes.rs` and `sc-opt` `late_cofactor_host.rs`, which include
//! this file by path).
#![allow(dead_code, unreachable_pub, reason = "each binary uses part of it")]

use craft_api::diag::Diagnostic;
use craft_db::constraints::Constraint;
use sc_synth::codes::SYN1509;

/// The commands of the constraints text `text` of the file `name`.
///
/// # Errors
/// `SYN1509` with the reader's first diagnostic when the text does not read.
pub fn read(text: &str, name: &str) -> Result<Vec<Constraint>, Diagnostic> {
    let (cmds, _) = sc_io::sdc::read(text.as_bytes(), name).map_err(|ds| {
        let why = ds.first().map_or_else(String::new, |d| {
            format!(": {} {}", d.code().as_str(), d.message)
        });
        Diagnostic::new(
            SYN1509,
            format!("the constraints `{name}` do not read{why}"),
        )
    })?;
    Ok(cmds)
}

/// The files of a sidecar: the text up to a line `#@mode <name>` is a file of the mode
/// `default`, each part after such a line a file of the mode `name`. A file is named `name`
/// (the first) or `name@<mode>`.
///
/// # Errors
/// `SYN1509` as [`read`].
pub fn read_modes(
    text: &str,
    name: &str,
) -> Result<Vec<(String, String, Vec<Constraint>)>, Diagnostic> {
    let mut parts: Vec<(String, String)> = vec![("default".to_owned(), String::new())];
    for line in text.lines() {
        if let Some(m) = line.strip_prefix("#@mode ") {
            parts.push((m.trim().to_owned(), String::new()));
        } else if let Some(last) = parts.last_mut() {
            last.1.push_str(line);
            last.1.push('\n');
        }
    }
    let mut out = Vec::new();
    for (i, (mode, body)) in parts.into_iter().enumerate() {
        if i > 0 || !body.trim().is_empty() {
            let file = if i == 0 {
                name.to_owned()
            } else {
                format!("{name}@{mode}")
            };
            let cmds = read(&body, &file)?;
            out.push((file, mode, cmds));
        }
    }
    Ok(out)
}

/// The constraints of the `SDC:` line of `case` (the file is named relative to the case file) as
/// (text, name), if the case has one.
///
/// # Errors
/// A bad request when the file does not read.
pub fn case_sdc(
    path: &datatest_stable::Utf8Path,
    case: &craft_lit::Case,
) -> Result<Option<(String, String)>, craft_lit::Failure> {
    case.sdc
        .as_ref()
        .map(|f| {
            let file = path.parent().map_or_else(|| f.into(), |p| p.join(f));
            std::fs::read_to_string(&file)
                .map(|t| (t, f.clone()))
                .map_err(|e| craft_lit::Failure {
                    code: String::new(),
                    message: format!("`SDC: {f}` does not read: {e}"),
                    bad_request: true,
                })
        })
        .transpose()
}
