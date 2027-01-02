//! Bus and bundle expansion: every member of a `bus` or `bundle` group becomes a pin of its
//! own, named by the naming style, before the merge and the electrical steps read the cell.
//!
//! Liberty Reference Manual R-2020.09: the `type` group (p91) gives the members of a bus, the
//! `bus` group (p136-138) and the `bundle` group (p129-130) give the defaults of every member,
//! and a `pin` group inside them overrides them for one member
//! or a range `name[hi:lo]`. `bus_naming_style` (p21) names the members, `%s[%d]` by default.
//! Timing groups of the bus and of a pin group are all kept: the member has the timing of the
//! bus, then that of its pin groups. An internal power group of a pin group replaces the group
//! of the bus with the same `related_pin` and `when`; the others of both are kept.
//!
//! The order of the members of a bus is kept (`BusOrder`, then `Master::buses`): `bit_from` is
//! the most significant bit (p91), so a netlist connects a whole bus by it.

use std::borrow::Cow;
use std::collections::HashMap;

use craft_db::library::{Master, MasterBus};
use craft_format::{Span, Spanned};
use craft_liberty::{Bus, BusKind, BusType, Cell, Library, Pin};

use crate::codes::{LB0054, LB0055, LB0056, LB0057, LB0058, LB0059, LB0061, LB0062};
use crate::ctx::Ctx;

/// The default `bus_naming_style` (Liberty RM R-2020.09, p21).
pub(crate) const DEFAULT_STYLE: &str = "%s[%d]";

/// The most members of one bus or bundle.
pub(crate) const MAX_MEMBERS: usize = 4096;

/// The most pins a cell has after expansion.
pub(crate) const MAX_CELL_PINS: usize = 65_536;

/// The member pin names of one bus of one cell, most significant bit first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BusOrder {
    pub(crate) cell: String,
    pub(crate) bus: String,
    pub(crate) members: Vec<String>,
}

/// As [`expand`], and the library is replaced by the expanded one when it has buses.
pub(crate) fn expand_in_place(lib: &mut Library, file: &str, ctx: &mut Ctx) -> Vec<BusOrder> {
    let (expanded, orders) = expand(lib, file, ctx);
    if let Cow::Owned(out) = expanded {
        *lib = out;
    }
    orders
}

/// The library with every `bus` and `bundle` of every cell replaced by its member pins, and the
/// member order of each bus. A library without buses is returned as it is. A group that cannot
/// be expanded is an error and is dropped.
pub(crate) fn expand<'a>(
    lib: &'a Library,
    file: &str,
    ctx: &mut Ctx,
) -> (Cow<'a, Library>, Vec<BusOrder>) {
    let mut orders = Vec::new();
    if lib.cells.iter().all(|c| c.buses.is_empty()) {
        return (Cow::Borrowed(lib), orders);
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
            let (pins, members) = expand_bus(lib, cell, bus, &style, file, ctx);
            if extra.len() + cell.pins.len() + pins.len() > MAX_CELL_PINS {
                ctx.emit(
                    LB0062,
                    format!(
                        "cell {}: more than {MAX_CELL_PINS} pins after expanding the buses",
                        cell.name
                    ),
                    Some(bus.span.loc(file)),
                );
                break;
            }
            if bus.kind == BusKind::Bus && !pins.is_empty() {
                orders.push(BusOrder {
                    cell: cell.name.clone(),
                    bus: bus.attrs.name.clone(),
                    members,
                });
            }
            extra.extend(pins);
        }
        cell.pins.extend(extra);
    }
    (Cow::Owned(out), orders)
}

/// Stores the member order of each bus in its master. `masters` are sorted by name, as are
/// their pins. A bus with a member the master lacks (a pin missing from the LEF) is left out;
/// the merge reports the pin.
pub(crate) fn attach(orders: &[BusOrder], masters: &mut [Master]) {
    for o in orders {
        let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(&o.cell)) else {
            continue;
        };
        let m = &mut masters[i];
        let pins: Option<Vec<u16>> = o
            .members
            .iter()
            .map(|n| {
                m.pins
                    .binary_search_by(|p| p.name.as_str().cmp(n))
                    .ok()
                    .and_then(|k| u16::try_from(k).ok())
            })
            .collect();
        if let Some(pins) = pins
            && !m.buses.iter().any(|b| b.name == o.bus)
        {
            m.buses.push(MasterBus {
                name: o.bus.clone(),
                pins,
            });
        }
    }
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

/// Why a `type` group gives no members.
#[derive(Debug, PartialEq, Eq)]
enum TypeError {
    /// The attributes contradict themselves or leave the members undefined.
    Shape(String),
    /// More members than [`MAX_MEMBERS`].
    TooMany(u64),
}

/// The member numbers of a `type` group, from `bit_from` (the most significant bit) to
/// `bit_to` (Liberty RM R-2020.09 p91). With both given, the order of the two decides the
/// direction (`downto`, if given, must agree). With one given, `bit_width` and `downto`
/// (default false, low to high) give the other; without `bit_width` the missing one is 0, the
/// default of the reference. With neither given, one member (number 0) is defined; a larger
/// `bit_width` alone does not say which numbers the members have, so it is an error.
fn type_members(t: &BusType) -> Result<Vec<i64>, TypeError> {
    let shape = |s: String| Err(TypeError::Shape(s));
    let int = |v: &Option<craft_text::num::Num>, what: &str| -> Result<Option<i64>, TypeError> {
        match v {
            None => Ok(None),
            Some(n) => {
                let r = n.value;
                if r.fract() == 0.0 && r.abs() < 1e9 {
                    #[allow(clippy::cast_possible_truncation, reason = "range checked")]
                    Ok(Some(r as i64))
                } else {
                    Err(TypeError::Shape(format!(
                        "{what} {} is not a whole number below 1e9",
                        n.text
                    )))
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
        return shape(format!("bit_width is {w}, it must be at least 1"));
    }
    // The direction for a missing end: high to low only when `downto` says so.
    let step = if t.downto == Some(true) { -1 } else { 1 };
    let (from, to) = match (from, to, width) {
        (Some(f), Some(t), w) => {
            let n = (f - t).abs() + 1;
            if let Some(w) = w
                && n != w
            {
                return shape(format!(
                    "bit_from {f} and bit_to {t} give {n} members, bit_width is {w}"
                ));
            }
            (f, t)
        }
        (Some(f), None, w) => (f, w.map_or(0, |w| f + step * (w - 1))),
        (None, Some(t), w) => (w.map_or(0, |w| t - step * (w - 1)), t),
        (None, None, None | Some(1)) => (0, 0),
        (None, None, Some(w)) => {
            return shape(format!(
                "bit_width is {w} but neither bit_from nor bit_to is given, so the member numbers are not defined"
            ));
        }
    };
    match t.downto {
        Some(true) if from < to => {
            return shape(format!(
                "downto is true but bit_from {from} is below bit_to {to}"
            ));
        }
        Some(false) if from > to => {
            return shape(format!(
                "downto is false but bit_from {from} is above bit_to {to}"
            ));
        }
        _ => {}
    }
    if from.min(to) < 0 {
        return shape(format!(
            "bit_from {from} and bit_to {to} give a member number below 0"
        ));
    }
    let count = (from - to).unsigned_abs() + 1;
    if count > MAX_MEMBERS as u64 {
        return Err(TypeError::TooMany(count));
    }
    let step = if from <= to { 1 } else { -1 };
    Ok((0..i64::try_from(count).unwrap_or(0))
        .map(|k| from + step * k)
        .collect())
}

/// The members of a bus: numbers and names, with the two lookups.
struct Members {
    list: Vec<(i64, String)>,
    by_number: HashMap<i64, usize>,
    by_name: HashMap<String, usize>,
}

impl Members {
    fn new(list: Vec<(i64, String)>) -> Self {
        let by_number = list.iter().enumerate().map(|(i, m)| (m.0, i)).collect();
        let by_name = list
            .iter()
            .enumerate()
            .map(|(i, m)| (m.1.clone(), i))
            .collect();
        Members {
            list,
            by_number,
            by_name,
        }
    }
}

/// The members a pin group name selects, as indices into the member list.
fn select(token: &str, bus: &str, style: &str, members: &Members) -> Result<Vec<usize>, String> {
    if let Some(&i) = members.by_name.get(token) {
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
    let count = a.abs_diff(b).saturating_add(1);
    if count > MAX_MEMBERS as u64 {
        return Err(format!("`{token}` selects more than {MAX_MEMBERS} bits"));
    }
    let step = if a <= b { 1 } else { -1 };
    (0..count)
        .map(|k| {
            // `a + step * k` stays between `a` and `b`, so it cannot leave the i64 range.
            let n = a + step * i64::try_from(k).unwrap_or(0);
            members
                .by_number
                .get(&n)
                .copied()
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
        max_fanout,
        fanout_load,
        clock_gate_clock_pin,
        clock_gate_enable_pin,
        clock_gate_test_pin,
        clock_gate_obs_pin,
        clock_gate_out_pin,
        function,
        three_state,
        related_power_pin,
        related_ground_pin,
        related_bias_pin,
        power_down_function,
        pg_function,
        switch_function,
        isolation_cell_enable_pin,
        isolation_cell_data_pin,
        isolation_enable_condition,
        level_shifter_enable_pin,
        level_shifter_data_pin,
        input_voltage_range,
        output_voltage_range,
        input_signal_level,
        output_signal_level,
        always_on,
        retention_pin,
        save_action,
        restore_action,
        std_cell_main_rail,
        antenna_diode_type,
        power_gating_pin,
        permit_power_down,
        alive_during_power_up,
        alive_during_partial_power_down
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
    // A group of a pin group with the same `related_pin` and `when` as one of the bus replaces
    // it on that member (the more specific group wins), so the energy is not counted twice.
    for g in &over.internal_power {
        base.internal_power
            .retain(|b| b.related_pin != g.related_pin || b.when != g.when);
        base.internal_power.push(g.clone());
    }
}

/// The member numbers and names of a bus or bundle, or `None` after an error.
fn member_list(
    lib: &Library,
    cell: &Cell,
    bus: &Bus,
    style: &str,
    file: &str,
    ctx: &mut Ctx,
) -> Option<Vec<(i64, String)>> {
    let name = bus.attrs.name.as_str();
    let at = |s: Span| Some(s.loc(file));
    match bus.kind {
        BusKind::Bus => {
            let Some(Spanned { value: ty, span }) = &bus.bus_type else {
                ctx.emit(
                    LB0054,
                    format!("cell {}: bus `{name}` has no bus_type", cell.name),
                    at(bus.span),
                );
                return None;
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
                return None;
            };
            match type_members(t) {
                Ok(m) => Some(
                    m.into_iter()
                        .map(|i| (i, member_name(style, name, i)))
                        .collect(),
                ),
                Err(TypeError::Shape(why)) => {
                    ctx.emit(
                        LB0056,
                        format!(
                            "cell {}: bus `{name}`: type `{ty}` is invalid: {why}",
                            cell.name
                        ),
                        at(t.span),
                    );
                    None
                }
                Err(TypeError::TooMany(n)) => {
                    ctx.emit(
                        LB0061,
                        format!(
                            "cell {}: bus `{name}`: type `{ty}` has {n} members, more than the limit of {MAX_MEMBERS}",
                            cell.name
                        ),
                        at(t.span),
                    );
                    None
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
                return None;
            }
            if bus.members.len() > MAX_MEMBERS {
                ctx.emit(
                    LB0061,
                    format!(
                        "cell {}: bundle `{name}` has {} members, more than the limit of {MAX_MEMBERS}",
                        cell.name,
                        bus.members.len()
                    ),
                    at(bus.span),
                );
                return None;
            }
            Some(
                bus.members
                    .iter()
                    .enumerate()
                    .map(|(k, m)| (i64::try_from(k).unwrap_or(0), m.clone()))
                    .collect(),
            )
        }
    }
}

/// The pins of one bus or bundle, and the member names most significant bit first.
fn expand_bus(
    lib: &Library,
    cell: &Cell,
    bus: &Bus,
    style: &str,
    file: &str,
    ctx: &mut Ctx,
) -> (Vec<Pin>, Vec<String>) {
    let name = bus.attrs.name.as_str();
    let at = |s: Span| Some(s.loc(file));
    let Some(list) = member_list(lib, cell, bus, style, file, ctx) else {
        return (Vec::new(), Vec::new());
    };
    let members = Members::new(list);
    let mut pins: Vec<Pin> = members
        .list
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
    (pins, members.list.into_iter().map(|m| m.1).collect())
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use craft_api::diag::Diagnostic;
    use craft_liberty::read;

    use super::*;

    fn lib(body: &str) -> Library {
        let src = format!("library (l) {{ delay_model : table_lookup; {body} }}");
        read(src.as_bytes(), "t.lib").unwrap().0
    }

    fn run(l: &Library) -> (Vec<Pin>, Vec<Diagnostic>) {
        let (pins, d, _) = run_orders(l);
        (pins, d)
    }

    fn run_orders(l: &Library) -> (Vec<Pin>, Vec<Diagnostic>, Vec<BusOrder>) {
        let mut ctx = Ctx::new();
        let (out, orders) = expand(l, "t.lib", &mut ctx);
        (out.cells[0].pins.clone(), ctx.finish(), orders)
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
    fn the_member_order_follows_the_type_not_the_numbers() {
        // RM Example 11: bit_from 0, bit_to 3 makes member 0 the most significant bit.
        let l = lib(
            "type (up) { base_type : array; data_type : bit; bit_width : 4; bit_from : 0; bit_to : 3; downto : false; } \
             cell (c) { bus (d) { bus_type : up; } }",
        );
        let (_, d, orders) = run_orders(&l);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(
            orders,
            [BusOrder {
                cell: "c".to_owned(),
                bus: "d".to_owned(),
                members: ["d[0]", "d[1]", "d[2]", "d[3]"].map(str::to_owned).to_vec(),
            }]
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
    fn internal_power_of_a_bus_goes_to_every_member() {
        let l = lib(&format!(
            "{T4} cell (c) {{ bus (d) {{ bus_type : t4; \
             internal_power () {{ when : \"(we)\"; rise_power (p) {{ values (\"0.5\"); }} }} \
             pin (d[3]) {{ internal_power () {{ fall_power (p) {{ values (\"0.7\"); }} }} }} }} }}"
        ));
        let (pins, d) = run(&l);
        assert!(d.is_empty(), "{d:?}");
        // The first member is the most significant bit, d[3].
        assert_eq!(pins[0].internal_power.len(), 2);
        assert_eq!(pins[3].internal_power.len(), 1);
        assert!(pins[0].internal_power[0].rise.is_some());
        assert!(pins[0].internal_power[1].fall.is_some());
    }

    #[test]
    fn a_pin_group_internal_power_replaces_the_bus_group_of_the_same_condition() {
        let l = lib(&format!(
            "{T4} cell (c) {{ bus (d) {{ bus_type : t4; \
             internal_power () {{ related_pin : \"clk\"; when : \"(we)\"; rise_power (p) {{ values (\"0.5\"); }} }} \
             internal_power () {{ related_pin : \"clk\"; when : \"(!we)\"; rise_power (p) {{ values (\"0.6\"); }} }} \
             pin (d[3]) {{ internal_power () {{ related_pin : \"clk\"; when : \"(we)\"; rise_power (p) {{ values (\"0.9\"); }} }} }} }} }}"
        ));
        let (pins, d) = run(&l);
        assert!(d.is_empty(), "{d:?}");
        // d[3] is the first member: the (we) group is its own, the (!we) group the bus's.
        let g: Vec<_> = pins[0]
            .internal_power
            .iter()
            .map(|g| {
                (
                    g.related_pin.clone(),
                    g.when.clone(),
                    g.rise.as_ref().map(|t| t.values[0].value),
                )
            })
            .collect();
        assert_eq!(
            g,
            [
                (vec!["clk".to_owned()], Some("(!we)".to_owned()), Some(0.6)),
                (vec!["clk".to_owned()], Some("(we)".to_owned()), Some(0.9)),
            ]
        );
        // The other members have both bus groups, with related_pin and when kept.
        assert_eq!(pins[1].internal_power.len(), 2);
        assert_eq!(pins[1].internal_power[0].when.as_deref(), Some("(we)"));
        assert_eq!(pins[1].internal_power[0].related_pin, ["clk"]);
    }

    #[test]
    fn the_naming_style_names_the_members_and_a_cell_style_wins() {
        let l = lib(&format!(
            "bus_naming_style : \"B%sP%d\"; {T4} cell (c) {{ bus (d) {{ bus_type : t4; }} }} \
             cell (e) {{ bus_naming_style : \"%d_%s\"; bus (d) {{ bus_type : t4; }} }}"
        ));
        let mut ctx = Ctx::new();
        let (out, _) = expand(&l, "t.lib", &mut ctx);
        assert_eq!(ctx.finish().len(), 0);
        assert_eq!(out.cells[0].pins[1].name, "BdP2");
        assert_eq!(out.cells[1].pins[1].name, "2_d");
    }

    #[test]
    fn a_bundle_has_its_listed_members_and_no_order_entry() {
        let l = lib(
            "cell (c) { bundle (g) { members (g0, g1); direction : output; pin (g1) { capacitance : 2; } } }",
        );
        let (pins, d, orders) = run_orders(&l);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(pins[0].name, "g0");
        assert_eq!(pins[1].name, "g1");
        assert!(pins[0].capacitance.is_none());
        assert_eq!(pins[1].capacitance.as_ref().unwrap().value, 2.0);
        assert_eq!(orders.len(), 0);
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
                "bus_naming_style : \"%s\"; type (t) { bit_width : 2; bit_from : 1; } cell (c) { bus (d) { bus_type : t; } }",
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
    fn a_pin_group_range_at_the_end_of_the_integers_is_a_diagnostic_not_a_panic() {
        let l = lib(&format!(
            "{T4} cell (c) {{ bus (d) {{ bus_type : t4; pin (d[9223372036854775807:-9223372036854775808]) {{ capacitance : 1; }} }} }}"
        ));
        let (pins, d) = run(&l);
        assert_eq!(pins.len(), 4);
        assert_eq!(d[0].code().as_str(), "LB0058");
        assert!(
            d[0].message.contains("selects more than 4096 bits"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn an_oversized_bus_is_refused_before_it_is_allocated() {
        let l = lib(
            "type (t) { bit_width : 100000; bit_from : 0; } cell (c) { bus (d) { bus_type : t; } }",
        );
        let m = only_code(&l, "LB0061");
        assert!(
            m.contains("has 100000 members, more than the limit of 4096"),
            "{m}"
        );
    }

    #[test]
    fn a_cell_with_too_many_pins_after_expansion_is_lb0062() {
        let body: String = (0..17).fold(String::new(), |mut acc, i| {
            let _ = write!(acc, "bus (b{i}) {{ bus_type : t; }} ");
            acc
        });
        let l = lib(&format!(
            "type (t) {{ bit_width : 4096; bit_from : 0; }} cell (c) {{ {body} }}"
        ));
        let (_, d) = run(&l);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].code().as_str(), "LB0062");
        assert!(
            d[0].message.contains("more than 65536 pins"),
            "{}",
            d[0].message
        );
    }

    fn members(attrs: &str) -> Result<Vec<i64>, TypeError> {
        let t = lib(&format!("type (t) {{ {attrs} }} cell (c) {{ }}"))
            .types
            .remove(0);
        type_members(&t)
    }

    #[test]
    fn type_members_follow_the_reference() {
        // RM Examples 11 and 12.
        assert_eq!(
            members("bit_width : 4; bit_from : 0; bit_to : 3; downto : false;").unwrap(),
            [0, 1, 2, 3]
        );
        assert_eq!(
            members("bit_width : 4; bit_from : 3; downto : true;").unwrap(),
            [3, 2, 1, 0]
        );
        // No order given: the order of the two ends decides.
        assert_eq!(members("bit_from : 7; bit_to : 4;").unwrap(), [7, 6, 5, 4]);
        // Defaults of the reference: bit_to 0, bit_width 1.
        assert_eq!(members("bit_from : 2;").unwrap(), [2, 1, 0]);
        assert_eq!(members("bit_width : 1;").unwrap(), [0]);
        assert_eq!(members("bit_width : 3; bit_from : 1;").unwrap(), [1, 2, 3]);
    }

    #[test]
    fn a_width_without_numbers_or_below_zero_is_a_shape_error() {
        let Err(TypeError::Shape(m)) = members("bit_width : 3; downto : true;") else {
            panic!("expected a shape error");
        };
        assert!(m.contains("neither bit_from nor bit_to"), "{m}");
        let Err(TypeError::Shape(m)) = members("bit_width : 3; bit_from : 0; downto : true;")
        else {
            panic!("expected a shape error");
        };
        assert!(m.contains("below 0"), "{m}");
    }
}
