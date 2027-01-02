//! The user data of clock tree synthesis: skew groups, balance points and exceptions, kept
//! in the record by flat pin name so they outlive adoption, removal and compaction.

use craft_api::diag::Diagnostic;
use craft_db::Design;

use crate::codes::{BAD_GROUP, BAD_NUMBER, UNKNOWN_PIN};
use crate::netlist::resolve_names;
use crate::record::{BalancePoint, ClockTreeRecord, SkewGroup, UserData};

/// Checks that every name is `instance/pin` of a live pin, or a live port of the top module.
/// Returns the names sorted and without repeats.
fn check(d: &Design, names: &[String]) -> Result<Vec<String>, Diagnostic> {
    let found = resolve_names(d, names);
    if let Some(miss) = names.iter().find(|w| !found.contains_key(w.as_str())) {
        return Err(Diagnostic::new(
            UNKNOWN_PIN,
            format!("no pin or port of the top module is named `{miss}`"),
        ));
    }
    Ok(found.into_keys().collect())
}

fn finite(what: &str, v: f64, nonneg: bool) -> Result<f64, Diagnostic> {
    if !v.is_finite() || nonneg && v < 0.0 {
        return Err(Diagnostic::new(
            BAD_NUMBER,
            format!(
                "`{what}` is {v}, which is not a finite number{}",
                if nonneg { " of at least 0" } else { "" }
            ),
        ));
    }
    // -0.0 is stored as 0.0.
    Ok(if v == 0.0 { 0.0 } else { v })
}

/// The record with skew group `name` set to `pins` (replacing a group of that name).
///
/// # Errors
/// `CTR0304` for an empty name or no pin, `CTR0301` for an unknown pin, `CTR0302` for a bad
/// target.
pub fn set_group(
    d: &Design,
    rec: &ClockTreeRecord,
    name: &str,
    pins: &[String],
    target_skew_ps: Option<f64>,
) -> Result<ClockTreeRecord, Diagnostic> {
    if name.is_empty() || pins.is_empty() {
        return Err(Diagnostic::new(
            BAD_GROUP,
            format!("skew group `{name}` needs a name and at least one pin"),
        ));
    }
    let target_skew_ps = target_skew_ps
        .map(|v| finite("target_skew_ps", v, true))
        .transpose()?;
    let pins = check(d, pins)?;
    let mut user = rec.user().clone();
    user.groups.retain(|g| g.name != name);
    let at = user.groups.partition_point(|g| g.name.as_str() < name);
    user.groups.insert(
        at,
        SkewGroup {
            name: name.to_owned(),
            pins,
            target_skew_ps,
        },
    );
    Ok(rec.with_user(user))
}

/// The record with balance point `pin` at `offset_ps` (replacing one on that pin).
///
/// # Errors
/// `CTR0301` for an unknown pin, `CTR0302` for a bad offset.
pub fn set_balance_point(
    d: &Design,
    rec: &ClockTreeRecord,
    pin: &str,
    offset_ps: f64,
) -> Result<ClockTreeRecord, Diagnostic> {
    let offset_ps = finite("offset_ps", offset_ps, false)?;
    let pin = check(d, &[pin.to_owned()])?.pop().unwrap_or_default();
    let mut user = rec.user().clone();
    user.balance_points.retain(|b| b.pin != pin);
    let at = user.balance_points.partition_point(|b| b.pin < pin);
    user.balance_points
        .insert(at, BalancePoint { pin, offset_ps });
    Ok(rec.with_user(user))
}

/// The record with `pins` added to the exceptions.
///
/// # Errors
/// `CTR0301` for an unknown pin.
pub fn add_exclude(
    d: &Design,
    rec: &ClockTreeRecord,
    pins: &[String],
) -> Result<ClockTreeRecord, Diagnostic> {
    let pins = check(d, pins)?;
    let mut user: UserData = rec.user().clone();
    user.exclude.extend(pins);
    user.exclude.sort_unstable();
    user.exclude.dedup();
    Ok(rec.with_user(user))
}
