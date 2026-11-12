//! The markers of a rule check as objects: the third source of `design.find`, next to the name
//! index and the clock tree record.
//!
//! A marker is a violation of the rule check of one scope (`route.check`); it is not in the
//! design, so it is asked for by a reference, `marker:<scope>/<n>`, and `design.find` lists the
//! markers of one check (`under`: `drc:<scope>`) in the order of the check: by layer, then
//! rectangle, rule kind and owners. A served view reads the check of its job `drc:<scope>`; a
//! session checks the design for the call (see `route::served::model_for`).
//!
//! The filters are parameters, each one an index of the model (`route::served`): `rule` (the rule
//! kind by its short name), `layer` (by name), `owner` (a `net:` or `inst:` reference) and
//! `within` (a box in DBU). A page starts from the narrowest source (the markers of the owner,
//! those in the box, those of the rule on the layer, or the layer) and filters it by the others;
//! with `rule` and `layer` only, a count is two binary searches. The cost of a request is the
//! page plus the source it filters, never the design.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_db::Design;
use sc_drc::{Measure, Owner, Rule, Violation};
use sc_kernel::Ctx;

use super::model::{parse_ref, ref_text};
use super::{Built, ErrorKind, Kind};
use crate::codes::{INSPECT_AMBIGUOUS, INSPECT_INVALID, INSPECT_NOT_FOUND};
use crate::route::ScopeParam;
use crate::route::served::{DrcModel, OwnerKey, model_for};

/// What a marker query asks, beyond the page.
#[derive(Clone, Debug, Default)]
pub struct MarkerFilter<'a> {
    /// The rule kind, by its short name (`metal_spacing`).
    pub rule: Option<&'a str>,
    /// The layer, by name.
    pub layer: Option<&'a str>,
    /// A `net:` or `inst:` reference.
    pub owner: Option<&'a str>,
    /// A box `[x0, y0, x1, y1]` in DBU; a marker that touches it is in.
    pub within: Option<[i32; 4]>,
}

impl MarkerFilter<'_> {
    /// Whether any filter is given.
    #[must_use]
    pub fn any(&self) -> bool {
        self.rule.is_some() || self.layer.is_some() || self.owner.is_some() || self.within.is_some()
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
    let (s, n) = name.split_once('/').ok_or_else(err)?;
    let scope = scope_of_under(&format!("drc:{s}")).map_err(|_| err())?;
    let n = n.parse::<u32>().map_err(|_| err())?;
    Ok((scope, n))
}

/// The text of a marker after `marker:`.
#[must_use]
pub(super) fn name(scope: ScopeParam, n: u32) -> String {
    format!("{}/{n}", scope.name())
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

/// The markers a query lists, ascending: from the narrowest source, filtered by the rest.
#[allow(
    clippy::many_single_char_names,
    reason = "d the design, m the model, f the filter"
)]
fn source(
    d: &Design,
    built: &Built,
    m: &DrcModel,
    f: &MarkerFilter<'_>,
) -> Result<Vec<u32>, Diagnostic> {
    let rule = f.rule.map(rule_of).transpose()?;
    let layer = f.layer.map(|l| layer_of(d, l)).transpose()?;
    let owner = f.owner.map(|o| owner_of(d, built, o)).transpose()?;
    let range = m.layer_range(layer);
    let keep = |i: u32| {
        let v = &m.violations[i as usize];
        range.contains(&i) && rule.is_none_or(|r| v.rule == r)
    };
    let ids: Vec<u32> = if let Some(k) = owner {
        let within = f.within;
        m.owner_entries(k)
            .iter()
            .map(|e| e.1)
            .filter(|&i| keep(i) && within.is_none_or(|b| meets(&m.violations[i as usize], b)))
            .collect()
    } else if let Some(b) = f.within {
        m.within(b.map(i64::from))?
            .into_iter()
            .filter(|&i| keep(i))
            .collect()
    } else if let Some(r) = rule {
        let all = m.of_rule(r);
        let a = all.partition_point(|&i| i < range.start);
        let z = all.partition_point(|&i| i < range.end);
        all[a..z].to_vec()
    } else {
        range.collect()
    };
    Ok(ids)
}

/// The number of markers a query matches; with `rule` and `layer` only, without listing them.
fn count(d: &Design, built: &Built, m: &DrcModel, f: &MarkerFilter<'_>) -> Result<u64, Diagnostic> {
    if f.owner.is_none() && f.within.is_none() {
        let range = m.layer_range(f.layer.map(|l| layer_of(d, l)).transpose()?);
        return Ok(match f.rule.map(rule_of).transpose()? {
            Some(r) => {
                let all = m.of_rule(r);
                (all.partition_point(|&i| i < range.end)
                    - all.partition_point(|&i| i < range.start)) as u64
            }
            None => u64::from(range.end - range.start),
        });
    }
    Ok(source(d, built, m, f)?.len() as u64)
}

fn meets(v: &Violation, b: [i32; 4]) -> bool {
    v.rect.lo.x <= b[2] && v.rect.hi.x >= b[0] && v.rect.lo.y <= b[3] && v.rect.hi.y >= b[1]
}

/// A page of markers.
pub(super) struct MarkerPage {
    /// The markers of the page: number and model.
    pub(super) items: Vec<u32>,
    /// The cursor of the next page.
    pub(super) next: Option<String>,
    /// With `count`, the number of matches.
    pub(super) count: Option<u64>,
    /// The model the page is of.
    pub(super) model: Arc<DrcModel>,
}

/// `design.find` of kind `marker`.
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    reason = "the parts of a find request; d the design, f the filter"
)]
///
/// # Errors
/// `APP1415` for a bad parameter, `APP1422` on a served view whose check has not run, the
/// errors of the check in a session.
pub(super) fn find(
    ctx: &Ctx,
    d: &Design,
    built: &Built,
    under: Option<&str>,
    after: Option<&str>,
    limit: usize,
    count_only: bool,
    f: &MarkerFilter<'_>,
) -> Result<MarkerPage, Diagnostic> {
    let Some(under) = under else {
        return Err(bad("`marker` needs `under`: `drc:<scope>`"));
    };
    let scope = scope_of_under(under)?;
    let model = model_for(ctx, scope)?;
    let from = match after {
        None => 0,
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
            i.saturating_add(1)
        }
    };
    if count_only {
        // With `after`, the matches after the cursor: a viewer finds the place of a marker in a
        // list as the count less this.
        let n = if after.is_some() {
            let ids = source(d, built, &model, f)?;
            (ids.len() - ids.partition_point(|&i| i < from)) as u64
        } else {
            count(d, built, &model, f)?
        };
        return Ok(MarkerPage {
            items: Vec::new(),
            next: None,
            count: Some(n),
            model,
        });
    }
    let ids = source(d, built, &model, f)?;
    let a = ids.partition_point(|&i| i < from);
    let page: Vec<u32> = ids[a..].iter().take(limit + 1).copied().collect();
    let more = page.len() > limit;
    let items: Vec<u32> = page.into_iter().take(limit).collect();
    let next = more
        .then(|| {
            items
                .last()
                .map(|&i| ref_text(Kind::Marker, &name(scope, i)))
        })
        .flatten();
    Ok(MarkerPage {
        items,
        next,
        count: None,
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
    built: &Built,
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
    put("rule", &|| v.rule.title().to_owned());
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
    put("owners", &|| {
        v.owners
            .iter()
            .flatten()
            .map(|o| owner_out(d, built, *o).2)
            .collect::<Vec<_>>()
            .join(", ")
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
