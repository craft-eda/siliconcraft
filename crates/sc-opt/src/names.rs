//! Names of new instances and nets: `g<k>` and the scalar `sc_hfn<k>`.
//!
//! The namer is [`sc_db::Names`] (the scan and the name forms are documented there). This type
//! wraps it to raise `OPT0026` for a module the plan did not announce.

use std::ops::Range;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::id::ModuleId;
use sc_db::{Design, HIER, HierRecord, ScopeLookup};

use crate::codes::NOT_SCANNED;

/// The next free index of each touched module. One pass over the instance, net and port tables
/// finds them; the cost is the design's tables once, not once per module.
#[derive(Clone, Debug)]
pub struct Names {
    names: sc_db::Names,
    scopes: Option<Arc<ScopeLookup>>,
}

fn not_scanned(e: sc_db::NotScanned) -> Diagnostic {
    Diagnostic::new(
        NOT_SCANNED,
        format!(
            "names were not scanned for module {}: an edit of a module that the plan did not announce",
            e.0
        ),
    )
}

impl Names {
    /// Names for an edit that adds no instance and no net (a resize): nothing is scanned.
    #[must_use]
    pub fn none() -> Names {
        Names {
            names: sc_db::Names::none(),
            scopes: None,
        }
    }

    /// Scans `d` for the names of the modules in `touched` (any order, duplicates allowed).
    #[must_use]
    pub fn scan(d: &Design, touched: &[ModuleId]) -> Names {
        let scopes = d
            .ext::<HierRecord>(&HIER)
            .filter(|r| r.is_flat())
            .map(|r| Arc::new(r.scope_lookup()));
        Names {
            names: sc_db::Names::scan(d, touched),
            scopes,
        }
    }

    /// Reads the instances and nets of the rows `insts` and `nets` (the rows a commit added), so
    /// the names go on past them without a scan of the design.
    pub fn scan_rows(&mut self, d: &Design, insts: Range<u32>, nets: Range<u32>) {
        self.names.scan_insts(d, insts);
        self.names.scan_nets(d, nets);
    }

    /// The next instance name `g<k>` of module `m`.
    ///
    /// # Errors
    /// `OPT0026` when `m` was not in the `touched` list of [`Names::scan`].
    pub fn inst(&mut self, m: ModuleId) -> Result<String, Diagnostic> {
        self.names.inst(m).map_err(not_scanned)
    }

    /// The next net name `sc_hfn<k>` of module `m`.
    ///
    /// # Errors
    /// `OPT0026` when `m` was not in the `touched` list of [`Names::scan`].
    pub fn net(&mut self, m: ModuleId) -> Result<String, Diagnostic> {
        self.names.net(m).map_err(not_scanned)
    }

    /// The recorded scopes of the design this was scanned from, `None` for a design that is not
    /// flat with a hierarchy record.
    pub(crate) fn scopes(&self) -> Option<&ScopeLookup> {
        self.scopes.as_deref()
    }
}
