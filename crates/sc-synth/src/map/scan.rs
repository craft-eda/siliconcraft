//! Test-ready mapping: what `scan` asks of the stage `map`, and what the map reports back.
//!
//! With the options on, a flop in the scan set maps to a scan cell of the libraries, with its
//! scan enable at the inactive value and its scan in at 0, so the area and the timing of the
//! mapping are those of the cell the chain uses (Wang, Wu and Wen, *VLSI Test Principles and
//! Architectures*, 2006, chapter 2). The scan set is every flop except the ones a pattern of
//! `dft.exclude` names. A flop that no scan cell fits is built as a plain flop and, with
//! [`NoScanTwin::Mux`], gets a library 2-input multiplexer in front of its data pin; with
//! [`NoScanTwin::Exclude`] it stays plain and is counted. Nothing here is read when the options
//! are absent: the mapping is then the one without them.

use craft_api::diag::Diagnostic;
use craft_text::glob::Pattern;

use super::seq::Level;
use crate::codes::{SYN1301, SYN1302, SYN1303, SYN1304, SYN1305, SYN1306, SYN1311};
use crate::matchlib::{ScanMux, dont_use::invalid};

/// What a flop without a scan cell gets (`dft.no_scan_twin`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoScanTwin {
    /// A library multiplexer in front of its data pin, kept in the chain.
    #[default]
    Mux,
    /// It stays a plain flop and is counted.
    Exclude,
}

/// The options of the test-ready mapping.
#[derive(Clone, Debug, Default)]
pub struct ScanMap {
    /// The patterns of `dft.exclude`, matched against the instance name of a flop within its
    /// module.
    pub exclude: Vec<Pattern>,
    /// The text of each pattern of `exclude`, for the notes.
    pub texts: Vec<String>,
    /// What a flop without a scan cell gets.
    pub no_scan_twin: NoScanTwin,
}

impl ScanMap {
    /// Compiles the patterns of `dft.exclude`.
    ///
    /// # Errors
    /// `SYN1305` for each pattern that is empty or ends in a lone backslash.
    pub fn new(exclude: &[String], no_scan_twin: NoScanTwin) -> Result<ScanMap, Vec<Diagnostic>> {
        let mut patterns = Vec::with_capacity(exclude.len());
        let mut diags = Vec::new();
        for (i, g) in exclude.iter().enumerate() {
            match invalid(g) {
                Some(why) => diags.push(
                    Diagnostic::new(
                        SYN1305,
                        format!("entry {i} of `dft.exclude`, `{g}`, is not a valid pattern: {why}"),
                    )
                    .with_payload(serde_json::json!({ "index": i, "pattern": g })),
                ),
                None => patterns.push(Pattern::parse(g)),
            }
        }
        if diags.is_empty() {
            Ok(ScanMap {
                exclude: patterns,
                texts: exclude.to_vec(),
                no_scan_twin,
            })
        } else {
            Err(diags)
        }
    }

    /// Whether a pattern of `dft.exclude` matches the instance name; every pattern that does is
    /// marked in `hits` (one entry per pattern).
    pub fn hit(&self, name: &str, hits: &mut Vec<bool>) -> bool {
        hits.resize(self.exclude.len(), false);
        let mut steps = u64::MAX;
        let mut any = false;
        for (p, h) in self.exclude.iter().zip(hits.iter_mut()) {
            if p.matches(name, &mut steps) == Some(true) {
                *h = true;
                any = true;
            }
        }
        any
    }

    /// The note `SYN1306` for the patterns that no flop of the design matched, given the union
    /// of the `hits` of every module.
    #[must_use]
    pub fn unmatched_note(&self, hits: &[bool]) -> Option<Diagnostic> {
        let none: Vec<&str> = self
            .texts
            .iter()
            .enumerate()
            .filter(|(i, _)| !hits.get(*i).copied().unwrap_or(false))
            .map(|(_, t)| t.as_str())
            .collect();
        (!none.is_empty()).then(|| {
            Diagnostic::new(
                SYN1306,
                format!(
                    "{} pattern{} of `dft.exclude` match{} no flop: {}",
                    none.len(),
                    if none.len() == 1 { "" } else { "s" },
                    if none.len() == 1 { "es" } else { "" },
                    none.join(", ")
                ),
            )
        })
    }

    /// Whether a pattern of `dft.exclude` matches the instance name.
    #[must_use]
    pub fn excludes(&self, name: &str) -> bool {
        // The budget cannot run out in practice; running out would count as no match.
        let mut steps = u64::MAX;
        self.exclude
            .iter()
            .any(|p| p.matches(name, &mut steps) == Some(true))
    }
}

/// The note `SYN1311`: `gates` clock gates took a cell without a test pin, because none of the
/// `usable` clock-gate cells of the `libraries` has one. `None` when no gate did.
#[must_use]
pub fn no_test_gate_note(gates: u32, usable: usize, libraries: &[&str]) -> Option<Diagnostic> {
    (gates > 0).then(|| {
        Diagnostic::new(
            SYN1311,
            format!(
                "{gates} clock gate{} took a cell without a test pin: none of the {usable} usable clock-gate cells of the libraries ({}) has one, so the stage `scan` cannot wire the scan enable to the gate",
                if gates == 1 { "" } else { "s" },
                libraries.join(", ")
            ),
        )
        .with_payload(serde_json::json!({ "gates": gates, "usable": usable, "libraries": libraries }))
    })
}

/// The scan pins of a scan cell as a flop shape reads them: the pins the mapping ties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScanPins {
    /// The scan in pin.
    pub(crate) si: u16,
    /// The scan enable pin and its active level.
    pub(crate) se: Level,
}

/// The multiplexer in front of the data pin of a flop with no scan cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MuxBind {
    /// The multiplexer cell and its pins.
    pub mux: ScanMux,
    /// The data pin of the flop that its output drives, an index in `Master::pins` of the
    /// flop cell.
    pub data_pin: u16,
}

/// What the test-ready mapping did to the flops, in bits (one per flop).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanCounts {
    /// Flops mapped to a scan cell.
    pub mapped: u32,
    /// Flops with no scan cell that took a multiplexer.
    pub mux: u32,
    /// Flops that a pattern of `dft.exclude` left plain.
    pub excluded_user: u32,
    /// Flops with no scan cell that stayed plain (`dft.no_scan_twin = exclude`).
    pub no_twin: u32,
    /// Clock gates (`scan` on) that took a cell without a test pin because the libraries
    /// have none with one.
    pub no_test_gate: u32,
}

impl ScanCounts {
    /// Adds `o` to these counts.
    pub fn add(&mut self, o: &ScanCounts) {
        self.mapped += o.mapped;
        self.mux += o.mux;
        self.excluded_user += o.excluded_user;
        self.no_twin += o.no_twin;
        self.no_test_gate += o.no_test_gate;
    }
}

/// How the mapping treats one flop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScanMode {
    /// The options are absent: a plain flop, as without them.
    Off,
    /// A scan cell.
    Scan,
    /// A plain flop behind a multiplexer.
    Mux,
    /// A plain flop: a pattern of `dft.exclude` names it.
    User,
    /// A plain flop: no scan cell fits and the knob says exclude.
    NoTwin,
}

/// The names kept in a note.
const FIRST: usize = 5;

/// The flops of a module in each class, in element order, for the notes.
#[derive(Debug, Default)]
pub(crate) struct ScanNames {
    user: Vec<String>,
    no_twin: Vec<String>,
    mux: Vec<String>,
    /// The flops that need a multiplexer when the libraries have none.
    no_mux_cell: Vec<String>,
    /// Flops mapped to a scan cell.
    pub(crate) mapped: u32,
    /// Clock gates that took a cell without a test pin.
    pub(crate) no_test_gate: u32,
    /// The patterns of `dft.exclude` that matched a flop of the module.
    pub(crate) hits: Vec<bool>,
}

impl ScanNames {
    /// Whether `dft.exclude` names the flop; marks the patterns that match it.
    pub(crate) fn hit(&mut self, map: &ScanMap, name: &str) -> bool {
        map.hit(name, &mut self.hits)
    }

    pub(crate) fn add(&mut self, mode: ScanMode, name: &str, has_mux_cell: bool) {
        match mode {
            ScanMode::Off => {}
            ScanMode::Scan => self.mapped += 1,
            ScanMode::User => self.user.push(name.to_owned()),
            ScanMode::NoTwin => self.no_twin.push(name.to_owned()),
            ScanMode::Mux if has_mux_cell => self.mux.push(name.to_owned()),
            ScanMode::Mux => self.no_mux_cell.push(name.to_owned()),
        }
    }

    pub(crate) fn counts(&self) -> ScanCounts {
        let n = |v: &[String]| u32::try_from(v.len()).unwrap_or(u32::MAX);
        ScanCounts {
            mapped: self.mapped,
            mux: n(&self.mux),
            excluded_user: n(&self.user),
            no_twin: n(&self.no_twin),
            no_test_gate: self.no_test_gate,
        }
    }

    /// The error when flops need a multiplexer and the libraries have none.
    pub(crate) fn error(&self, module: &str) -> Option<Diagnostic> {
        (!self.no_mux_cell.is_empty()).then(|| {
            Diagnostic::new(
                SYN1304,
                format!(
                    "module {module}: {}",
                    text(
                        &self.no_mux_cell,
                        "flop bits have no scan cell and need a multiplexer, and the libraries have no usable 2-input multiplexer"
                    )
                ),
            )
        })
    }

    /// The notes of a module: `dft.exclude`, no scan cell with the knob at exclude, a
    /// multiplexer.
    pub(crate) fn notes(&self, module: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for (code, v, what) in [
            (
                SYN1301,
                &self.user,
                "flop bits left plain because `dft.exclude` names them",
            ),
            (
                SYN1302,
                &self.no_twin,
                "flop bits left plain because no scan cell has their function and `dft.no_scan_twin` is `exclude`",
            ),
            (
                SYN1303,
                &self.mux,
                "flop bits took a multiplexer in front of the data pin because no scan cell has their function",
            ),
        ] {
            if !v.is_empty() {
                out.push(Diagnostic::new(
                    code,
                    format!("module {module}: {}", text(v, what)),
                ));
            }
        }
        out
    }
}

/// `<n> <what>, the first: <names>`.
fn text(names: &[String], what: &str) -> String {
    let first: Vec<&str> = names.iter().take(FIRST).map(String::as_str).collect();
    format!("{} {what}; the first: {}", names.len(), first.join(", "))
}
