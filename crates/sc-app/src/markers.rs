//! The markers of a rule check as objects: the third source of `design.find`, next to the name
//! index and the clock tree record.
//!
//! A marker is a violation of the rule check of one scope (`route.check`); it is not in the
//! design, so it is asked for by a reference, `marker:<scope>/<n>`, and `design.find` lists the
//! markers of one check (`under`: `drc:<scope>`) in the order of the check: by layer, then
//! rectangle, rule kind and owners. A served view reads the check of its job `drc:<scope>`; a
//! session checks the design for the call (see `route::served::model_for`).
//!
//! The filters are parameters, each read from an index of the model (`route::served`): `rule`
//! (one rule kind or a list, by short name), `layer` (by name), `owner` (a `net:` or `inst:`
//! reference) and `within` (a box in DBU; a marker is in when the centre of its rectangle is, the
//! definition of the bins). Without `within` the order is that of the check; with it, by bin
//! (column, row) and then by marker, so that a box resumes bin by bin. A page resumes after its
//! cursor and costs the page; a count by rule and layer is binary searches and a count of a box
//! the totals of its bins. A filter that has to be tested on each marker (an owner with a rule or
//! a layer, a box with a layer or an owner, the bins a box cuts) looks at no more markers than the
//! work budget of the request; past it the answer has `cut` (a page then ends at the last marker
//! looked at, and a count is a lower bound).

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_db::Design;
use sc_drc::{Measure, Owner, Rule};
use sc_kernel::Ctx;

use super::model::{parse_ref, ref_text};
use super::{Built, ErrorKind, Kind};
use crate::route::ScopeParam;
use crate::route::served::{DrcModel, OwnerKey, Select, model_for, rule_index};
use sc_cmd_base::codes::{INSPECT_AMBIGUOUS, INSPECT_INVALID, INSPECT_NOT_FOUND};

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

fn bad(m: impl Into<String>) -> Diagnostic {
    Diagnostic::new(INSPECT_INVALID, m.into())
}

/// The scope of `drc:<scope>`.
fn scope_of_under(under: &str) -> Result<ScopeParam, Diagnostic> {
    match crate::served::JobKey::parse(under) {
        Some(crate::served::JobKey::Drc(s)) => Ok(s),
        _ => Err(bad(
            "`under` of `marker` is the check of a scope: `drc:routed`, `drc:wiring` or `drc:all`",
        )),
    }
}

/// The scope and the number of the text after `marker:`: `all/17`.
///
/// # Errors
/// `APP1415` when it is not a scope and a number.
pub(super) fn parse(name: &str) -> Result<(ScopeParam, u32), Diagnostic> {
    let err = || bad("a marker reference is `marker:<scope>/<n>`, for example `marker:all/17`");
    let (s, n) = sc_core::hier_name::split_pin(name).ok_or_else(err)?;
    let scope = scope_of_under(&format!("drc:{s}")).map_err(|_| err())?;
    let n = n.parse::<u32>().map_err(|_| err())?;
    Ok((scope, n))
}

/// The text of a marker after `marker:`.
#[must_use]
pub(super) fn name(scope: ScopeParam, n: u32) -> String {
    sc_core::hier_name::object_parts(scope.name(), &n.to_string()).concat()
}

/// The rule kind of a short name.
fn rule_of(text: &str) -> Result<Rule, Diagnostic> {
    Rule::ALL
        .into_iter()
        .find(|r| r.name() == text)
        .ok_or_else(|| {
            bad(format!(
                "`rule` is the short name of a rule kind, as `route.check` gives it; `{text}` is none"
            ))
        })
}

/// The library layer of a name.
fn layer_of(d: &Design, text: &str) -> Result<u16, Diagnostic> {
    d.libs
        .as_deref()
        .and_then(|l| l.layers().iter().position(|x| x.name == text))
        .and_then(|i| u16::try_from(i).ok())
        .ok_or_else(|| {
            bad(format!(
                "`layer` is a layer of the library; `{text}` is none"
            ))
        })
}

/// The owner a reference names.
fn owner_of(d: &Design, built: &Built, text: &str) -> Result<OwnerKey, Diagnostic> {
    let (kind, n) = parse_ref(text).map_err(|e| bad(e.message))?;
    let to = |e: super::Error| {
        let code = match e.kind {
            ErrorKind::NotFound => INSPECT_NOT_FOUND,
            ErrorKind::Ambiguous => INSPECT_AMBIGUOUS,
            _ => INSPECT_INVALID,
        };
        Diagnostic::new(code, e.message)
    };
    let _ = d;
    match kind {
        Kind::Net => built.get(Kind::Net, n).map(OwnerKey::Net).map_err(to),
        Kind::Instance => built.get(Kind::Instance, n).map(OwnerKey::Inst).map_err(to),
        _ => Err(bad(
            "`owner` is a net or an instance: `net:` or `inst:` and its name",
        )),
    }
}

/// The selection of the model for the filters of a request.
fn select(d: &Design, built: &Built, f: &MarkerFilter<'_>) -> Result<Select, Diagnostic> {
    let rules = if f.rule.is_empty() {
        None
    } else {
        let mut r: Vec<u8> = f
            .rule
            .iter()
            .map(|t| rule_of(t).map(rule_index))
            .collect::<Result<_, _>>()?;
        r.sort_unstable();
        r.dedup();
        Some(r)
    };
    Ok(Select {
        rules,
        layer: f.layer.map(|l| layer_of(d, l)).transpose()?,
        owner: f.owner.map(|o| owner_of(d, built, o)).transpose()?,
        within: f.within.map(|b| b.map(i64::from)),
    })
}

/// A page of markers.
pub(super) struct MarkerPage {
    /// The markers of the page: number and model.
    pub(super) items: Vec<u32>,
    /// The cursor of the next page.
    pub(super) next: Option<String>,
    /// With `count`, the number of matches.
    pub(super) count: Option<u64>,
    /// The work budget stopped the walk.
    pub(super) cut: bool,
    /// The model the page is of.
    pub(super) model: Arc<DrcModel>,
}

/// `design.find` of kind `marker`.
///
/// # Errors
/// `APP1415` for a bad parameter, `APP1422` on a served view whose check has not run, the
/// errors of the check in a session.
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    reason = "the parts of a find request; d the design, f the filter"
)]
pub(super) fn find(
    ctx: &Ctx,
    d: &Design,
    built: &Built,
    under: Option<&str>,
    after: Option<&str>,
    limit: usize,
    count_only: bool,
    budget: u64,
    f: &MarkerFilter<'_>,
) -> Result<MarkerPage, Diagnostic> {
    let Some(under) = under else {
        return Err(bad("`marker` needs `under`: `drc:<scope>`"));
    };
    let scope = scope_of_under(under)?;
    let model = model_for(ctx, scope)?;
    let after = match after {
        None => None,
        Some(a) => {
            let (k, n) = parse_ref(a).map_err(|e| bad(e.message))?;
            let (s, i) = if k == Kind::Marker {
                parse(n)?
            } else {
                return Err(bad("`after` is a `marker:` reference"));
            };
            if s != scope {
                return Err(bad("`after` is a marker of the check of `under`"));
            }
            if i as usize >= model.violations.len() {
                return Err(bad("`after` is past the last marker of the check"));
            }
            Some(i)
        }
    };
    let sel = select(d, built, f)?;
    if count_only {
        // With `after`, the matches after the cursor: a viewer finds the place of a marker in a
        // list as the count less this.
        let (n, cut, _) = model.count(&sel, after, budget);
        return Ok(MarkerPage {
            items: Vec::new(),
            next: None,
            count: Some(n),
            cut,
            model,
        });
    }
    let w = model.page(&sel, after, limit, budget);
    // The next page starts after the last marker of this one, or after the last one looked at
    // when the budget cut the walk.
    let resume = if w.cut {
        w.last
    } else if w.more {
        w.ids.last().copied()
    } else {
        None
    };
    Ok(MarkerPage {
        next: resume.map(|i| ref_text(Kind::Marker, &name(scope, i))),
        items: w.ids,
        count: None,
        cut: w.cut,
        model,
    })
}

/// The name a viewer shows for an owner, with its kind and reference when it is an object.
pub(super) fn owner_out(d: &Design, built: &Built, o: Owner) -> (String, Option<String>, String) {
    let inst = |i: u32| built.full_name(d, Kind::Instance, i);
    match o {
        Owner::Net(n) => {
            let name = built.full_name(d, Kind::Net, n);
            ("net".to_owned(), Some(ref_text(Kind::Net, &name)), name)
        }
        Owner::Pin(i, p) if i == u32::MAX => ("io_pin".to_owned(), None, format!("(I/O pin {p})")),
        Owner::Pin(i, _) | Owner::Obstruction(i) => {
            let name = inst(i);
            (
                "instance".to_owned(),
                Some(ref_text(Kind::Instance, &name)),
                name,
            )
        }
        Owner::FloatingPower => (
            "supply".to_owned(),
            None,
            "(unconnected power pins)".to_owned(),
        ),
        Owner::FloatingGround => (
            "supply".to_owned(),
            None,
            "(unconnected ground pins)".to_owned(),
        ),
        Owner::Blockage(b) => ("blockage".to_owned(), None, format!("(blockage {b})")),
    }
}

/// The fields of marker `i` that `want` accepts, in the order of the field table.
pub(super) fn fields(
    d: &Design,
    m: &DrcModel,
    i: u32,
    want: &dyn Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    let v = &m.violations[i as usize];
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let mut put = |k: &'static str, f: &dyn Fn() -> String| {
        if want(k) {
            out.push((k, f()));
        }
    };
    put("rule", &|| v.rule.name().to_owned());
    put("title", &|| v.rule.title().to_owned());
    put("code", &|| v.rule.code().as_str().to_owned());
    put("layer", &|| {
        d.libs.as_deref().map_or_else(
            || format!("#{}", v.layer),
            |l| crate::route::layer_name(l, v.layer),
        )
    });
    put("rect", &|| {
        format!(
            "{} {} {} {}",
            v.rect.lo.x, v.rect.lo.y, v.rect.hi.x, v.rect.hi.y
        )
    });
    if let Some(ms) = v.measure {
        let (kind, required, value, dxy) = match ms {
            Measure::Spacing { required, value } => ("spacing", required, Some(value), None),
            Measure::Diagonal { required, dx, dy } => ("diagonal", required, None, Some((dx, dy))),
            Measure::Width { required, value } => ("width", required, Some(value), None),
            Measure::Area { required, value } => ("area", required, Some(value), None),
        };
        put("measure", &|| kind.to_owned());
        put("required", &|| required.to_string());
        if let Some(x) = value {
            put("value", &|| x.to_string());
        }
        if let Some((dx, dy)) = dxy {
            put("dx", &|| dx.to_string());
            put("dy", &|| dy.to_string());
        }
    }
    out
}

/// The marker a `marker:` reference names, with its model.
///
/// # Errors
/// `APP1415` for a bad reference, `APP1416` for a number past the last marker, `APP1422` on a
/// served view whose check has not run.
pub(super) fn target(
    ctx: &Ctx,
    name: &str,
) -> Result<(Arc<DrcModel>, ScopeParam, u32), Diagnostic> {
    let (scope, n) = parse(name)?;
    let model = model_for(ctx, scope)?;
    if n as usize >= model.violations.len() {
        return Err(Diagnostic::new(
            INSPECT_NOT_FOUND,
            format!(
                "the check of scope `{}` has {} markers; there is no marker {n}",
                scope.name(),
                model.violations.len()
            ),
        ));
    }
    Ok((model, scope, n))
}

/// Refuses the marker filters for a kind that is not `marker`.
///
/// # Errors
/// `APP1415` when a marker filter is given.
pub(super) fn no_filters(f: &MarkerFilter<'_>) -> Result<(), Diagnostic> {
    if f.any() {
        return Err(bad(
            "`rule`, `layer`, `owner` and `within` are the filters of `marker`",
        ));
    }
    Ok(())
}
