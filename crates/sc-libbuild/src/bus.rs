//! Bus and bundle expansion: every member of a `bus` or `bundle` group becomes a pin of its
//! own, named by the naming style, before the merge and the electrical steps read the cell.
//!
//! Liberty Reference Manual R-2020.09: the `type` group (p91) gives the members of a bus, the
//! `bus` group (p136) and the `bundle` group (p129) give the defaults of every member, and a
//! `pin` group inside them (p135 for a bundle, p136 for a bus) overrides them for one member
//! or a range `name[hi:lo]`. `bus_naming_style` (p21) names the members, `%s[%d]` by default.
//! Timing groups of the bus and of a pin group are all kept: the member has the timing of the
//! bus, then that of its pin groups.

use std::borrow::Cow;

use sc_io::liberty::{Bus, BusKind, BusType, Cell, Library, Pin};
use sc_io::{Span, Spanned};

use crate::codes::{LB0054, LB0055, LB0056, LB0057, LB0058, LB0059};
use crate::ctx::Ctx;

/// The default `bus_naming_style` (Liberty RM R-2020.09, p21).
pub(crate) const DEFAULT_STYLE: &str = "%s[%d]";

/// The most members of one bus or bundle.
pub(crate) const MAX_MEMBERS: usize = 4096;

/// The most pins a cell has after expansion.
pub(crate) const MAX_CELL_PINS: usize = 65_536;

/// The library with every `bus` and `bundle` of every cell replaced by its member pins. A
/// library without buses is returned as it is. A group that cannot be expanded is an error and
/// is dropped.
pub(crate) fn expand<'a>(lib: &'a Library, file: &str, ctx: &mut Ctx) -> Cow<'a, Library> {
    if lib.cells.iter().all(|c| c.buses.is_empty()) {
        return Cow::Borrowed(lib);
    }
    let mut out = lib.clone();
    for cell in &mut out.cells {
        if cell.buses.is_empty() {
            continue;
        }
        let buses = std::mem::take(&mut cell.buses);
        let style = cell
            .bus_naming_style
            .as_ref()
            .or(lib.bus_naming_style.as_ref());
        let style = match style {
            None => Some(DEFAULT_STYLE.to_owned()),
            Some(s) => {
                if valid_style(&s.value) {
                    Some(s.value.clone())
                } else {
                    ctx.emit(
                        LB0057,
                        format!(
                            "cell {}: bus_naming_style `{}` needs one `%s`, one `%d` and no `:`",
                            cell.name, s.value
                        ),
                        Some(s.span.loc(file)),
                    );
                    None
                }
            }
        };
        let Some(style) = style else { continue };
        let mut extra: Vec<Pin> = Vec::new();
        for bus in &buses {
            let pins = expand_bus(lib, cell, bus, &style, file, ctx);
            if extra.len() + cell.pins.len() + pins.len() > MAX_CELL_PINS {
                ctx.emit(
                    LB0056,
                    format!(
                        "cell {}: more than {MAX_CELL_PINS} pins after expanding the buses",
                        cell.name
                    ),
                    Some(bus.span.loc(file)),
                );
                break;
            }
            extra.extend(pins);
        }
        cell.pins.extend(extra);
    }
    Cow::Owned(out)
}

/// A style has exactly one `%s` and one `%d`, in any order, and no colon.
fn valid_style(s: &str) -> bool {
    s.matches("%s").count() == 1 && s.matches("%d").count() == 1 && !s.contains(':')
}

fn member_name(style: &str, bus: &str, index: i64) -> String {
    style
        .replacen("%s", bus, 1)
        .replacen("%d", &index.to_string(), 1)
}

/// The member numbers of a `type` group, from `bit_from` to `bit_to`.
fn type_members(t: &BusType) -> Result<Vec<i64>, String> {
    let int = |v: &Option<sc_io::num::Num>, what: &str| -> Result<Option<i64>, String> {
        match v {
            None => Ok(None),
            Some(n) => {
                let r = n.value;
                if r.fract() == 0.0 && r.abs() < 1e9 {
                    #[allow(clippy::cast_possible_truncation, reason = "range checked")]
                    Ok(Some(r as i64))
                } else {
                    Err(format!("{what} {} is not a whole number in range", n.text))
                }
            }
        }
    };
    let width = int(&t.bit_width, "bit_width")?;
    let from = int(&t.bit_from, "bit_from")?;
    let to = int(&t.bit_to, "bit_to")?;
    if let Some(w) = width
        && w < 1
    {
        return Err(format!("bit_width is {w}, it must be at least 1"));
    }
    let down = t.downto;
    let (from, to) = match (from, to, width) {
        (Some(f), Some(t), w) => {
            if let Some(w) = w
                && (f - t).abs() + 1 != w
            {
                return Err(format!(
                    "bit_from {f} and bit_to {t} give {} members, bit_width is {w}",
                    (f - t).abs() + 1
                ));
            }
            (f, t)
        }
        (f, t, w) => {
            // RM p91: bit_from and bit_to default to 0, bit_width to 1.
            let w = w.unwrap_or(1);
            let step = if down == Some(true) { -1 } else { 1 };
            match (f, t) {
                (Some(f), None) => (f, f + step * (w - 1)),
                (None, Some(t)) => (t - step * (w - 1), t),
                _ => (0, step * (w - 1)),
            }
        }
    };
    match down {
        Some(true) if from < to => {
            return Err(format!(
                "downto is true but bit_from {from} is below bit_to {to}"
            ));
        }
        Some(false) if from > to => {
            return Err(format!(
                "downto is false but bit_from {from} is above bit_to {to}"
            ));
        }
        _ => {}
    }
    let count = usize::try_from(i64::abs(from - to) + 1).unwrap_or(usize::MAX);
    if count > MAX_MEMBERS {
        return Err(format!(
            "{count} members, more than the limit of {MAX_MEMBERS}"
        ));
    }
    let step = if from <= to { 1 } else { -1 };
    Ok((0..count)
        .map(|k| from + step * i64::try_from(k).unwrap_or(0))
        .collect())
}

/// The numbers a pin group name selects, as indices into `members`.
fn select(
    token: &str,
    bus: &str,
    style: &str,
    members: &[(i64, String)],
) -> Result<Vec<usize>, String> {
    if let Some(i) = members.iter().position(|m| m.1 == token) {
        return Ok(vec![i]);
    }
    let range = token
        .strip_prefix(bus)
        .and_then(|r| r.strip_prefix('['))
        .and_then(|r| r.strip_suffix(']'));
    let Some(range) = range else {
        return Err(format!(
            "`{token}` is not a member of `{bus}` (style `{style}`)"
        ));
    };
    let parse = |s: &str| s.trim().parse::<i64>().ok();
    let (a, b) = match range.split_once(':') {
        Some((a, b)) => (parse(a), parse(b)),
        None => (parse(range), parse(range)),
    };
    let (Some(a), Some(b)) = (a, b) else {
        return Err(format!("`{token}` is not a bit or a range of bits"));
    };
    let count = usize::try_from((a - b).abs() + 1).unwrap_or(usize::MAX);
    if count > MAX_MEMBERS {
        return Err(format!("`{token}` selects more than {MAX_MEMBERS} bits"));
    }
    let step = if a <= b { 1 } else { -1 };
    (0..count)
        .map(|k| {
            let n = a + step * i64::try_from(k).unwrap_or(0);
            members
                .iter()
                .position(|m| m.0 == n)
                .ok_or_else(|| format!("`{token}` selects bit {n}, which `{bus}` does not have"))
        })
        .collect()
}

/// Puts the set attributes of `over` on `base`; timing groups are appended.
fn overlay(base: &mut Pin, over: &Pin) {
    macro_rules! set {
        ($($f:ident),*) => { $(if over.$f.is_some() { base.$f.clone_from(&over.$f); })* };
    }
    set!(
        direction,
        capacitance,
        rise_capacitance,
        fall_capacitance,
        max_transition,
        max_capacitance,
        clock_gate_clock_pin,
        clock_gate_enable_pin,
        clock_gate_test_pin,
        clock_gate_obs_pin,
        clock_gate_out_pin,
        function,
        three_state
    );
    base.clock |= over.clock;
    let (b, o) = (&mut base.thresholds, &over.thresholds);
    macro_rules! set_t {
        ($($f:ident),*) => { $(if o.$f.is_some() { b.$f.clone_from(&o.$f); })* };
    }
    set_t!(
        input_rise,
        input_fall,
        slew_lower_rise,
        slew_lower_fall,
        slew_upper_rise,
        slew_upper_fall
    );
    base.timing.extend(over.timing.iter().cloned());
}

fn expand_bus(
    lib: &Library,
    cell: &Cell,
    bus: &Bus,
    style: &str,
    file: &str,
    ctx: &mut Ctx,
) -> Vec<Pin> {
    let name = bus.attrs.name.as_str();
    let at = |s: Span| Some(s.loc(file));
    let members: Vec<(i64, String)> = match bus.kind {
        BusKind::Bus => {
            let Some(Spanned { value: ty, span }) = &bus.bus_type else {
                ctx.emit(
                    LB0054,
                    format!("cell {}: bus `{name}` has no bus_type", cell.name),
                    at(bus.span),
                );
                return Vec::new();
            };
            // A type of the cell hides one of the library with the same name.
            let Some(t) = cell.types.iter().chain(&lib.types).find(|t| &t.name == ty) else {
                ctx.emit(
                    LB0055,
                    format!(
                        "cell {}: bus `{name}` has bus_type `{ty}`, which no type group defines",
                        cell.name
                    ),
                    at(*span),
                );
                return Vec::new();
            };
            match type_members(t) {
                Ok(m) => m
                    .into_iter()
                    .map(|i| (i, member_name(style, name, i)))
                    .collect(),
                Err(why) => {
                    ctx.emit(
                        LB0056,
                        format!(
                            "cell {}: bus `{name}`: type `{ty}` is invalid: {why}",
                            cell.name
                        ),
                        at(t.span),
                    );
                    return Vec::new();
                }
            }
        }
        BusKind::Bundle => {
            if bus.members.is_empty() || bus.members.iter().any(String::is_empty) {
                ctx.emit(
                    LB0059,
                    format!("cell {}: bundle `{name}` lists no members", cell.name),
                    at(bus.span),
                );
                return Vec::new();
            }
            if bus.members.len() > MAX_MEMBERS {
                ctx.emit(
                    LB0056,
                    format!(
                        "cell {}: bundle `{name}` has more than {MAX_MEMBERS} members",
                        cell.name
                    ),
                    at(bus.span),
                );
                return Vec::new();
            }
            bus.members
                .iter()
                .enumerate()
                .map(|(k, m)| (i64::try_from(k).unwrap_or(0), m.clone()))
                .collect()
        }
    };
    let mut pins: Vec<Pin> = members
        .iter()
        .map(|(_, member)| {
            let mut p = bus.attrs.clone();
            p.name.clone_from(member);
            p
        })
        .collect();
    for group in &bus.pins {
        let mut picked: Vec<usize> = Vec::new();
        for token in group
            .name
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|t| !t.is_empty())
        {
            match select(token, name, style, &members) {
                Ok(v) => picked.extend(v),
                Err(why) => {
                    ctx.emit(
                        LB0058,
                        format!("cell {}: bus `{name}`: pin group {why}", cell.name),
                        at(group.span),
                    );
                }
            }
        }
        for i in picked {
            overlay(&mut pins[i], group);
        }
    }
    pins
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Diagnostic;
    use sc_io::liberty::read;

    use super::*;

    fn lib(body: &str) -> Library {
        let src = format!("library (l) {{ delay_model : table_lookup; {body} }}");
        read(src.as_bytes(), "t.lib").unwrap().0
    }

    fn run(l: &Library) -> (Vec<Pin>, Vec<Diagnostic>) {
        let mut ctx = Ctx::new();
        let out = expand(l, "t.lib", &mut ctx);
        (out.cells[0].pins.clone(), ctx.finish())
    }

    const T4: &str = "type (t4) { base_type : array; data_type : bit; bit_width : 4; bit_from : 3; bit_to : 0; downto : true; }";

    #[test]
    fn a_bus_becomes_one_pin_per_member_in_msb_first_order() {
        let l = lib(&format!(
            "{T4} cell (c) {{ bus (d) {{ bus_type : t4; direction : input; capacitance : 0.5; }} }}"
        ));
        let (pins, d) = run(&l);
        assert!(d.is_empty(), "{d:?}");
        let names: Vec<&str> = pins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["d[3]", "d[2]", "d[1]", "d[0]"]);
        assert!(pins.iter().all(|p| p.direction.as_deref() == Some("input")));
        assert!(
            pins.iter()
                .all(|p| p.capacitance.as_ref().unwrap().value.to_bits() == 0.5_f64.to_bits())
        );
    }

    #[test]
    fn pin_groups_override_a_range_and_timing_is_added() {
        let l = lib(&format!(
            "{T4} cell (c) {{ bus (d) {{ bus_type : t4; capacitance : 0.5; \
             timing () {{ related_pin : \"clk\"; timing_type : setup_rising; }} \
             pin (d[1:0]) {{ capacitance : 0.7; timing () {{ related_pin : \"clk\"; timing_type : hold_rising; }} }} \
             pin (d[3]) {{ capacitance : 0.9; }} }} }}"
        ));
        let (pins, d) = run(&l);
        assert!(d.is_empty(), "{d:?}");
        let cap = |i: usize| pins[i].capacitance.as_ref().unwrap().value;
        assert_eq!([cap(0), cap(1), cap(2), cap(3)], [0.9, 0.5, 0.7, 0.7]);
        assert_eq!(pins[0].timing.len(), 1);
        assert_eq!(pins[3].timing.len(), 2);
        assert_eq!(
            pins[3].timing[1].timing_type.as_deref(),
            Some("hold_rising")
        );
    }

    #[test]
    fn the_naming_style_names_the_members_and_a_cell_style_wins() {
        let l = lib(&format!(
            "bus_naming_style : \"B%sP%d\"; {T4} cell (c) {{ bus (d) {{ bus_type : t4; }} }} \
             cell (e) {{ bus_naming_style : \"%d_%s\"; bus (d) {{ bus_type : t4; }} }}"
        ));
        let mut ctx = Ctx::new();
        let out = expand(&l, "t.lib", &mut ctx);
        assert_eq!(ctx.finish().len(), 0);
        assert_eq!(out.cells[0].pins[1].name, "BdP2");
        assert_eq!(out.cells[1].pins[1].name, "2_d");
    }

    #[test]
    fn a_bundle_has_its_listed_members() {
        let l = lib(
            "cell (c) { bundle (g) { members (g0, g1); direction : output; pin (g1) { capacitance : 2; } } }",
        );
        let (pins, d) = run(&l);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(pins[0].name, "g0");
        assert_eq!(pins[1].name, "g1");
        assert!(pins[0].capacitance.is_none());
        assert_eq!(pins[1].capacitance.as_ref().unwrap().value, 2.0);
    }

    fn only_code(l: &Library, code: &str) -> String {
        let (pins, d) = run(l);
        assert!(pins.is_empty(), "{pins:?}");
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].code().as_str(), code);
        d[0].message.clone()
    }

    #[test]
    fn broken_buses_have_their_own_codes() {
        let m = only_code(
            &lib("cell (c) { bus (d) { direction : input; } }"),
            "LB0054",
        );
        assert!(m.contains("bus `d` has no bus_type"), "{m}");
        let m = only_code(&lib("cell (c) { bus (d) { bus_type : nope; } }"), "LB0055");
        assert!(m.contains("`nope`"), "{m}");
        let m = only_code(
            &lib(
                "type (t) { bit_width : 3; bit_from : 0; bit_to : 5; } cell (c) { bus (d) { bus_type : t; } }",
            ),
            "LB0056",
        );
        assert!(m.contains("6 members, bit_width is 3"), "{m}");
        let m = only_code(
            &lib(
                "bus_naming_style : \"%s\"; type (t) { bit_width : 2; } cell (c) { bus (d) { bus_type : t; } }",
            ),
            "LB0057",
        );
        assert!(m.contains("one `%s`, one `%d`"), "{m}");
        let m = only_code(
            &lib("cell (c) { bundle (g) { direction : input; } }"),
            "LB0059",
        );
        assert!(m.contains("lists no members"), "{m}");
    }

    #[test]
    fn a_pin_group_outside_the_bus_is_lb0058() {
        let l = lib(&format!(
            "{T4} cell (c) {{ bus (d) {{ bus_type : t4; pin (d[7:4]) {{ capacitance : 1; }} }} }}"
        ));
        let (pins, d) = run(&l);
        assert_eq!(pins.len(), 4);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].code().as_str(), "LB0058");
        assert!(
            d[0].message
                .contains("selects bit 7, which `d` does not have"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn an_oversized_bus_is_refused_before_it_is_allocated() {
        let l = lib("type (t) { bit_width : 100000; } cell (c) { bus (d) { bus_type : t; } }");
        let m = only_code(&l, "LB0056");
        assert!(m.contains("more than the limit of 4096"), "{m}");
    }

    #[test]
    fn type_defaults_follow_the_reference() {
        let mut t = lib("type (t) { bit_width : 3; } cell (c) { }")
            .types
            .remove(0);
        assert_eq!(type_members(&t).unwrap(), [0, 1, 2]);
        t.downto = Some(true);
        assert_eq!(type_members(&t).unwrap(), [0, -1, -2]);
        let t = lib("type (t) { bit_from : 7; bit_to : 4; } cell (c) { }")
            .types
            .remove(0);
        assert_eq!(type_members(&t).unwrap(), [7, 6, 5, 4]);
    }
}
