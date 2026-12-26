//! The VHDL frontend on the `downto` library, linked in-process.
//!
//! [`elaborate`] analyses VHDL-2008 sources (IEEE Std 1076-2008), elaborates one top entity
//! with the `design` stage of `downto` and returns the name and the ports of the top unit.
//! [`exchange`] gives the whole design as the exchange that `sc-frontend` lowers to Word IR.
//! Both run on a thread of their own, and a panic there is a [`Failure::Internal`].

mod adapter;
mod guard;

use downto::SourceId;
pub use downto::api::{Diagnostic, Severity};
use downto::api::{ElabRequest, FIRST_BUNDLED_FILE, Session};
use downto::design::Design;
pub use downto::design::Mode;
use sc_frontend::exchange::Exchange;
use std::ops::Range;
use std::sync::Arc;

/// A VHDL source file.
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    /// The library the file is analysed into, such as `work`.
    pub library: &'a str,
    /// The logical path, which names the file in diagnostics.
    pub path: &'a str,
    /// The text.
    pub text: &'a str,
}

/// A diagnostic of `downto` with the path of its file. A source id in it is the position of
/// the file in the sources of the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The path of the file that the diagnostic is in.
    pub path: Arc<str>,
    /// The diagnostic.
    pub diagnostic: Diagnostic,
}

/// A port of the top unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Port {
    /// The name, in lower case unless it is an extended identifier.
    pub name: String,
    /// The mode (IEEE 1076-2008 6.5.2).
    pub mode: Mode,
}

/// The top unit of an elaborated design. Names are in lower case unless they are extended
/// identifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Top {
    /// The library of the entity.
    pub library: String,
    /// The entity.
    pub entity: String,
    /// The architecture that was elaborated.
    pub architecture: String,
    /// The ports in the order of the port clause.
    pub ports: Vec<Port>,
    /// The warnings and notes of the elaboration.
    pub findings: Vec<Finding>,
}

/// Why there is no top unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The request does not fit the sources, for example a top entity that is not there.
    Request(String),
    /// The sources have errors: every diagnostic, warnings and notes included.
    Sources(Vec<Finding>),
    /// The sources use constructs that have no place in the exchange yet: every use, so that
    /// nothing is left out in silence. Only [`exchange`] gives it.
    Unsupported(Vec<Unsupported>),
    /// A fault of the adapter: its exchange breaks a rule of the format.
    Adapter(String),
    /// A fault inside the frontend, with the text of its panic, or no thread to run it on. It says
    /// nothing about the sources.
    Internal(String),
}

/// The use of a construct that [`exchange`] does not map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// The construct in words, with the reason where `downto` gives one.
    pub construct: String,
    /// The path of the file, one of the caller's or of a bundled package.
    pub path: Arc<str>,
    /// The bytes of the construct in the text of the file.
    pub range: Range<usize>,
}

/// Elaborates the entity `entity` of `library` from `sources`.
///
/// # Errors
///
/// [`Failure::Request`] when the top entity is not in the sources, [`Failure::Sources`] when
/// `downto` reports an error or gives no top unit, and [`Failure::Internal`] when the frontend
/// panics.
pub fn elaborate(sources: &[Source<'_>], library: &str, entity: &str) -> Result<Top, Failure> {
    guard::run(|| {
        let (design, findings) = design(sources, library, entity)?;
        let Some(top) = design.top else {
            return Err(Failure::Sources(findings));
        };
        let unit = &design.units[top.index()].unit;
        Ok(Top {
            library: unit.library.to_string(),
            entity: unit.entity.to_string(),
            architecture: unit.architecture.to_string(),
            ports: unit
                .ports
                .iter()
                .map(|port| Port {
                    name: unit.objects[port.object.index()].name.to_string(),
                    mode: port.mode,
                })
                .collect(),
            findings,
        })
    })
}

/// The exchange of the design under the entity `entity` of `library`, with the conventions of
/// the GHDL worker. The file id of a source is its position in `sources`, and the warnings and
/// notes of `downto` are the diagnostics of the exchange.
///
/// # Errors
///
/// As for [`elaborate`]; [`Failure::Unsupported`] when the design uses a construct that is not
/// mapped, and [`Failure::Adapter`] when the exchange breaks a rule of its format.
pub fn exchange(sources: &[Source<'_>], library: &str, entity: &str) -> Result<Exchange, Failure> {
    guard::run(|| {
        let (design, findings) = design(sources, library, entity)?;
        adapter::adapt(&design, sources, &findings)
    })
}

/// The design without an error, with its warnings and notes.
fn design(
    sources: &[Source<'_>],
    library: &str,
    entity: &str,
) -> Result<(Design, Vec<Finding>), Failure> {
    let mut session = Session::default();
    for (i, source) in sources.iter().enumerate() {
        let id = u32::try_from(i)
            .ok()
            .filter(|&id| id < FIRST_BUNDLED_FILE.0)
            .ok_or_else(|| Failure::Request("too many source files".to_owned()))?;
        session.set_file(SourceId(id), source.path, source.library, source.text);
    }
    let report = session
        .design(&ElabRequest::new(library, entity))
        .map_err(Failure::Request)?;
    let findings: Vec<Finding> = report
        .diagnostics
        .into_iter()
        .map(|(path, diagnostic)| Finding { path, diagnostic })
        .collect();
    let failed = findings
        .iter()
        .any(|f| f.diagnostic.severity == Severity::Error);
    if failed {
        return Err(Failure::Sources(findings));
    }
    Ok((report.design, findings))
}
