//! Marker query trait decoupling `sc-cmd-view` from DRC and routing models.
//!
//! A host (`sc-app`) supplies a [`MarkerSource`] backed by the DRC check model when registering
//! `sc-cmd-view`.

use craft_api::diag::Diagnostic;
use craft_cmd_base::codes::INSPECT_INVALID;
use craft_db::Design;
use craft_kernel::Ctx;

use super::Built;

/// What a marker query asks, beyond the page.
#[derive(Clone, Debug, Default)]
pub struct MarkerFilter<'a> {
    /// The rule kinds, by short name (`metal_spacing`); none for all.
    pub rule: &'a [String],
    /// The layer, by name.
    pub layer: Option<&'a str>,
    /// A `net:` or `inst:` reference.
    pub owner: Option<&'a str>,
    /// A box `[x0, y0, x1, y1]` in DBU, the upper edges outside; a marker is in when the centre
    /// of its rectangle is.
    pub within: Option<[i32; 4]>,
}

impl MarkerFilter<'_> {
    /// Whether any filter is given.
    #[must_use]
    pub fn any(&self) -> bool {
        !self.rule.is_empty()
            || self.layer.is_some()
            || self.owner.is_some()
            || self.within.is_some()
    }
}

/// Refuses the marker filters for a kind that is not `marker`.
///
/// # Errors
/// `APP1415` when a marker filter is given.
pub fn no_filters(f: &MarkerFilter<'_>) -> Result<(), Diagnostic> {
    if f.any() {
        return Err(Diagnostic::new(
            INSPECT_INVALID,
            "`rule`, `layer`, `owner` and `within` are the filters of `marker`",
        ));
    }
    Ok(())
}

/// An owner of a marker, formatted for `design.find` and `design.object`.
#[derive(Clone, Debug)]
pub struct MarkerOwner {
    /// `net` or `instance` for an object of the design; `io_pin`, `supply` or `blockage` else.
    pub kind: String,
    /// The typed reference of a net or an instance.
    pub reference: Option<String>,
    /// The full name, or a description in parentheses.
    pub name: String,
}

/// One marker row of a `design.find` page.
#[derive(Clone, Debug)]
pub struct MarkerItem {
    /// Marker index within its check.
    pub id: u32,
    /// Text after `marker:`.
    pub name: String,
    /// Requested fields, in the order of the field table.
    pub fields: Vec<(&'static str, String)>,
    /// Owners when the `owners` field was requested.
    pub owners: Option<Vec<MarkerOwner>>,
}

/// A page (or count) of markers.
#[derive(Clone, Debug)]
pub struct MarkerPage {
    /// The markers of the page.
    pub items: Vec<MarkerItem>,
    /// The cursor of the next page.
    pub next: Option<String>,
    /// With `count`, the number of matches.
    pub count: Option<u64>,
    /// The work budget stopped the walk.
    pub cut: bool,
}

/// One marker returned by `design.object`.
#[derive(Clone, Debug)]
pub struct MarkerObject {
    /// Marker index within its check.
    pub id: u32,
    /// Text after `marker:`.
    pub name: String,
    /// Marker rectangle `[x0, y0, x1, y1]` in DBU.
    pub rect: [i32; 4],
    /// All fields of the marker, in the order of the field table.
    pub fields: Vec<(&'static str, String)>,
    /// Owners of the marker, in the order of the check.
    pub owners: Vec<MarkerOwner>,
}

/// Parameters of a marker `design.find` call.
pub struct MarkerFindRequest<'a> {
    /// Scope reference (`drc:<scope>`).
    pub under: Option<&'a str>,
    /// Cursor (`marker:<scope>/<n>`).
    pub after: Option<&'a str>,
    /// Page size.
    pub limit: usize,
    /// When true, count only.
    pub count_only: bool,
    /// Work budget.
    pub budget: u64,
    /// Marker filters.
    pub filter: &'a MarkerFilter<'a>,
    /// Requested field names.
    pub fields: &'a [String],
    /// Whether to include owners on each item.
    pub want_owners: bool,
}

/// Source of DRC rule-check markers for `design.find` and `design.object`.
pub trait MarkerSource: Send + Sync {
    /// Lists or counts markers matching `req`.
    ///
    /// # Errors
    /// `APP1415` for a bad parameter, `APP1422` on a served view whose check has not run, or
    /// the errors of the check in a session.
    fn find(
        &self,
        ctx: &Ctx,
        d: &Design,
        built: &Built,
        req: &MarkerFindRequest<'_>,
    ) -> Result<MarkerPage, Diagnostic>;

    /// Describes one marker referenced by `name` (the text after `marker:`).
    ///
    /// # Errors
    /// `APP1415` for a bad reference, `APP1416` for an out-of-range marker, `APP1422` on a
    /// served view whose check has not run.
    fn object(
        &self,
        ctx: &Ctx,
        d: &Design,
        built: &Built,
        name: &str,
    ) -> Result<MarkerObject, Diagnostic>;
}
