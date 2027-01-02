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

use craft_api::diag::Diagnostic;
use craft_cmd_base::codes::{INSPECT_AMBIGUOUS, INSPECT_INVALID, INSPECT_NOT_FOUND};
use craft_db::Design;
use craft_kernel::Ctx;
use sc_cmd_view::inspect::model::{parse_ref, ref_text};
use sc_cmd_view::inspect::{
    Built, ErrorKind, Kind, MarkerFilter, MarkerFindRequest, MarkerItem, MarkerObject, MarkerOwner,
    MarkerPage, MarkerSource,
};
use sc_drc::{Measure, Owner, Rule, Violation};

use crate::route::ScopeParam;
use crate::route::served::{DrcModel, OwnerKey, Select, model_for, rule_index};

/// `MarkerSource` backed by `route::served::DrcModel`.
pub(crate) struct DrcMarkers;

impl MarkerSource for DrcMarkers {
    fn find(
        &self,
        ctx: &Ctx,
        design: &Design,
        built: &Built,
        req: &MarkerFindRequest<'_>,
    ) -> Result<MarkerPage, Diagnostic> {
        let Some(under) = req.under else {
            return Err(bad("`marker` needs `under`: `drc:<scope>`"));
        };
        let scope = scope_of_under(under)?;
        let model = model_for(ctx, scope)?;
        let after = match req.after {
            None => None,
            Some(cursor) => {
                let (kind, text) = parse_ref(cursor).map_err(|e| bad(e.message))?;
                let (after_scope, idx) = if kind == Kind::Marker {
                    parse(text)?
                } else {
                    return Err(bad("`after` is a `marker:` reference"));
                };
                if after_scope != scope {
                    return Err(bad("`after` is a marker of the check of `under`"));
                }
                if idx as usize >= model.violations.len() {
                    return Err(bad("`after` is past the last marker of the check"));
                }
                Some(idx)
            }
        };
        let sel = select(design, built, req.filter)?;
        if req.count_only {
            // With `after`, the matches after the cursor: a viewer finds the place of a marker in
            // a list as the count less this.
            let (total, cut, _) = model.count(&sel, after, req.budget);
            return Ok(MarkerPage {
                items: Vec::new(),
                next: None,
                count: Some(total),
                cut,
            });
        }
        let walk = model.page(&sel, after, req.limit, req.budget);
        // The next page starts after the last marker of this one, or after the last one looked at
        // when the budget cut the walk.
        let resume = if walk.cut {
            walk.last
        } else if walk.more {
            walk.ids.last().copied()
        } else {
            None
        };
        let scope = model.scope;
        let items = walk
            .ids
            .iter()
            .map(|&idx| MarkerItem {
                id: idx,
                name: name(scope, idx),
                fields: fields(design, &model, idx, &|key| {
                    req.fields.iter().any(|f| f == key)
                }),
                owners: req
                    .want_owners
                    .then(|| violation_owners(design, built, &model.violations[idx as usize])),
            })
            .collect();
        Ok(MarkerPage {
            items,
            next: resume.map(|idx| ref_text(Kind::Marker, &name(scope, idx))),
            count: None,
            cut: walk.cut,
        })
    }

    fn object(
        &self,
        ctx: &Ctx,
        d: &Design,
        built: &Built,
        asked: &str,
    ) -> Result<MarkerObject, Diagnostic> {
        let (model, scope, n) = target(ctx, asked)?;
        let v = &model.violations[n as usize];
        Ok(MarkerObject {
            id: n,
            name: name(scope, n),
            rect: [v.rect.lo.x, v.rect.lo.y, v.rect.hi.x, v.rect.hi.y],
            fields: fields(d, &model, n, &|_| true),
            owners: violation_owners(d, built, v),
        })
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
fn parse(name: &str) -> Result<(ScopeParam, u32), Diagnostic> {
    let err = || bad("a marker reference is `marker:<scope>/<n>`, for example `marker:all/17`");
    let (s, n) = craft_core::hier_name::split_pin(name).ok_or_else(err)?;
    let scope = scope_of_under(&format!("drc:{s}")).map_err(|_| err())?;
    let n = n.parse::<u32>().map_err(|_| err())?;
    Ok((scope, n))
}

/// The text of a marker after `marker:`.
#[must_use]
fn name(scope: ScopeParam, n: u32) -> String {
    craft_core::hier_name::object_parts(scope.name(), &n.to_string()).concat()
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
    let to = |e: sc_cmd_view::inspect::Error| {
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

/// The owners of a violation, in the order of the check.
fn violation_owners(d: &Design, built: &Built, v: &Violation) -> Vec<MarkerOwner> {
    v.owners
        .iter()
        .flatten()
        .map(|o| {
            let (kind, reference, name) = owner_out(d, built, *o);
            MarkerOwner {
                kind,
                reference,
                name,
            }
        })
        .collect()
}

/// The name a viewer shows for an owner, with its kind and reference when it is an object.
fn owner_out(d: &Design, built: &Built, o: Owner) -> (String, Option<String>, String) {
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
fn fields(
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
fn target(ctx: &Ctx, name: &str) -> Result<(Arc<DrcModel>, ScopeParam, u32), Diagnostic> {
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
