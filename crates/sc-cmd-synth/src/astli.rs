//! `elaborate` with the knob `frontend.sv_reader` at `astli`: the sources read by `sc-astli`
//! and what it says of them as diagnostics.

use std::collections::BTreeMap;

use sc_api::diag::{Diagnostic, Location};
use sc_astli::{Failure, Finding, Library, Options, Place, SKIPPED, Severity, Top};
use sc_frontend::codes::{
    ASTLI_ERROR, ASTLI_NOTE, ASTLI_SETTING, ASTLI_TOP, ASTLI_UNSUPPORTED, ASTLI_WARNING,
    SYNTHESIS_DEFINE_APPLIED, TRANSLATE_OFF_APPLIED,
};
use sc_frontend::exchange::bundle::{Compat, CompilationUnit, SLANG_SETTINGS, SlangOptions};
use sc_frontend::lower::{Lowered, Peaks};
use sc_frontend::rtl::{FileKind, Rtl};
use serde_json::json;

/// The Word IR of `rtl` from its `tops`, each with the overrides `parameters`, with the cells of
/// `library`.
///
/// # Errors
/// `RTL0443` for a setting that `sc-astli` does not take, else every reason that there is no
/// Word IR (`RTL0438`, `RTL0441`, `RTL0442`, or a code of a module that stands for a library
/// cell), with the warnings and notes.
pub(super) fn read(
    rtl: &Rtl,
    tops: &[String],
    parameters: &[(String, String)],
    options: &SlangOptions,
    library: Library<'_>,
) -> Result<Lowered, Vec<Diagnostic>> {
    if let Some(setting) = not_taken(rtl, options) {
        let message = format!("the reader `astli` does not take {setting}");
        return Err(vec![Diagnostic::new(ASTLI_SETTING, message)]);
    }
    let tops: Vec<Top<'_>> = tops.iter().map(|name| Top { name, parameters }).collect();
    let read = Options {
        translate_off: options.translate_off,
        synthesis_define: options.synthesis_define,
    };
    match sc_astli::elaborate(rtl, read, &tops, library) {
        Ok(done) => {
            let mut diags = settings(rtl, options, &done.findings);
            diags.extend(diagnostics(done.findings));
            diags.extend(done.unused);
            Ok(Lowered {
                ir: done.ir,
                tops: done.tops,
                parameter_sets: done.parameter_sets,
                diags,
                peaks: Peaks::default(),
            })
        }
        Err(Failure::Request(why)) => Err(vec![Diagnostic::new(ASTLI_TOP, why)]),
        Err(Failure::Sources(findings)) => Err(diagnostics(findings)),
        Err(Failure::Unsupported(uses)) => Err(uses
            .into_iter()
            .map(|u| {
                let message = format!("the reader `astli` has no form for {}", u.construct);
                Diagnostic::new(ASTLI_UNSUPPORTED, message).at(location(u.place))
            })
            .collect()),
        Err(Failure::Cells(d)) => Err(d),
        Err(Failure::Word(d)) => Err(vec![d]),
    }
}

/// The first setting that `sc-astli` does not take, in words.
fn not_taken(rtl: &Rtl, options: &SlangOptions) -> Option<&'static str> {
    let files = rtl.files();
    let sources = files.iter().filter(|(kind, ..)| *kind == FileKind::Source);
    if rtl.has_vhdl() {
        Some("a design with VHDL sources")
    } else if rtl.unit() != CompilationUnit::PerFile && sources.count() > 1 {
        Some("one compilation unit of several files (`compilation_unit` of `read`)")
    } else if options.compat != Compat::Default {
        Some("`frontend.compat`")
    } else if options.allow_use_before_declare {
        Some("`frontend.allow_use_before_declare`")
    } else {
        None
    }
}

/// The notes of the settings that change what is read, as the slang worker gives them.
fn settings(rtl: &Rtl, options: &SlangOptions, findings: &[Finding]) -> Vec<Diagnostic> {
    let mut notes = Vec::new();
    if options.synthesis_define {
        let given = rtl.defines();
        let macro_ = SLANG_SETTINGS.synthesis_macro;
        let name = macro_.split('=').next().unwrap_or(macro_);
        let by_request = given.iter().any(|(n, _)| *n == name);
        let mut defines: Vec<String> = given
            .iter()
            .map(|(n, value)| value.map_or_else(|| (*n).to_owned(), |v| format!("{n}={v}")))
            .collect();
        let what = if by_request {
            format!("the macro {name} is defined by the request, which wins")
        } else {
            defines.push(macro_.to_owned());
            format!("the macro {name} is defined")
        };
        let message = format!("{what}; defines in effect: {}", defines.join(", "));
        notes.push(Diagnostic::new(SYNTHESIS_DEFINE_APPLIED, message));
    }
    if options.translate_off {
        let count = findings.iter().filter(|f| f.code == SKIPPED).count();
        let regions = if count == 1 { "region" } else { "regions" };
        notes.push(Diagnostic::new(
            TRANSLATE_OFF_APPLIED,
            format!(
                "text between a start and an end comment is skipped: {count} {regions} skipped"
            ),
        ));
    }
    notes
}

/// The findings as diagnostics, in their order. The skipped regions are left to [`settings`],
/// and equal notes are one, at the first place and with the number of uses.
fn diagnostics(findings: Vec<Finding>) -> Vec<Diagnostic> {
    let mut uses: BTreeMap<(&'static str, String), usize> = BTreeMap::new();
    for f in findings.iter().filter(|f| f.severity == Severity::Note) {
        *uses.entry((f.code, f.message.clone())).or_default() += 1;
    }
    let mut diags = Vec::new();
    for f in findings.into_iter().filter(|f| f.code != SKIPPED) {
        let (code, message) = match f.severity {
            Severity::Error => (ASTLI_ERROR, f.message),
            Severity::Warning => (ASTLI_WARNING, f.message),
            Severity::Note => match uses.remove(&(f.code, f.message.clone())) {
                Some(1) => (ASTLI_NOTE, f.message),
                Some(n) => (ASTLI_NOTE, format!("{} ({n} uses)", f.message)),
                // A later use of a message that is out.
                None => continue,
            },
        };
        diags.push(
            Diagnostic::new(code, message)
                .with_payload(json!({"astli": f.code}))
                .at(location(f.place)),
        );
    }
    diags
}

fn location(place: Place) -> Location {
    Location::Span {
        file: place.path,
        start: place.start,
        end: place.end,
    }
}
