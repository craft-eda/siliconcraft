//! Groups cell masters into cell families and footprint classes.

use std::collections::HashMap;

use craft_core::id::{FamilyId, FootprintId, LibCellId};
use craft_db::library::{
    ClockGate, Family, FnVar, Footprint, Function, MAX_TABLE_VARS, Master, MasterPin, PinDirection,
    PinUse, SeqKind,
};

use crate::codes::LB0028;
use crate::ctx::Ctx;

/// One simulated function: its truth table words, or `None` when the pin has no function.
type Table = Option<Vec<u64>>;

/// What makes two masters members of the same cell family.
#[derive(Hash, PartialEq, Eq)]
struct FamilyKey {
    /// `(name, direction, use)` of every pin, sorted.
    pins: Vec<(String, u8, u8)>,
    /// Per output or inout signal pin: `(name, function, three_state)`.
    outputs: Vec<(String, Table, Table)>,
    /// The sequential kind, the simulated `clocked_on`, `next_state`, `clear`, `preset` and the
    /// clock-gating description.
    seq: Option<(u8, Vec<Table>, Option<ClockGate>)>,
}

/// A shape as `(layer, lo, hi)`.
type ShapeKey = (u32, (i32, i32), (i32, i32));

/// What makes two masters members of the same footprint class.
#[derive(Hash, PartialEq, Eq)]
struct FootprintKey {
    size: (i32, i32),
    site: Option<u32>,
    /// `(name, shapes)` of every pin, sorted by name. A shape is `(layer, lo, hi)`.
    pins: Vec<(String, Vec<ShapeKey>)>,
}

fn direction_code(d: PinDirection) -> u8 {
    match d {
        PinDirection::Input => 0,
        PinDirection::Output => 1,
        PinDirection::Inout => 2,
        PinDirection::Internal => 3,
    }
}

fn use_code(u: PinUse) -> u8 {
    match u {
        PinUse::Signal => 0,
        PinUse::Clock => 1,
        PinUse::Power => 2,
        PinUse::Ground => 3,
        PinUse::Analog => 4,
    }
}

fn is_signal(p: &MasterPin) -> bool {
    matches!(p.use_, PinUse::Signal | PinUse::Clock)
}

/// Why a Liberty master has no cell family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoFamily {
    /// A signal output has no function (for example a statetable cell).
    NoFunction,
    /// The signal inputs plus two state variables are more than 16 variables.
    TooWide,
    /// A function uses a variable that is not a signal input or a state variable.
    OutsideVariable,
}

impl NoFamily {
    fn key(self) -> &'static str {
        match self {
            Self::NoFunction => "no function",
            Self::TooWide => "too wide",
            Self::OutsideVariable => "outside variable",
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::NoFunction => "a signal output has no function",
            Self::TooWide => "more than 16 function variables",
            Self::OutsideVariable => "a function uses a variable that is not a signal input",
        }
    }
}

/// The family key of `m`. `Ok(None)` when `m` has no Liberty data; `Err` with the reason when
/// `m` has Liberty data but no family.
fn family_key(m: &Master) -> Result<Option<FamilyKey>, NoFamily> {
    if !m.has_liberty {
        return Ok(None);
    }
    let mut pins: Vec<(String, u8, u8)> = m
        .pins
        .iter()
        .map(|p| {
            (
                p.name.clone(),
                direction_code(p.direction),
                use_code(p.use_),
            )
        })
        .collect();
    pins.sort();
    let mut vars: Vec<FnVar> = Vec::new();
    for (i, p) in m.pins.iter().enumerate() {
        if is_signal(p) && matches!(p.direction, PinDirection::Input | PinDirection::Inout) {
            vars.push(FnVar::Pin(u16::try_from(i).map_err(|_| NoFamily::TooWide)?));
        }
    }
    vars.push(FnVar::State(0));
    vars.push(FnVar::State(1));
    if vars.len() > MAX_TABLE_VARS {
        return Err(NoFamily::TooWide);
    }
    let table = |f: &Function| f.table_words(&vars).ok_or(NoFamily::OutsideVariable);
    let mut outputs = Vec::new();
    for p in &m.pins {
        if is_signal(p) && matches!(p.direction, PinDirection::Output | PinDirection::Inout) {
            let f = p.function.as_ref().ok_or(NoFamily::NoFunction)?;
            let function = Some(table(f)?);
            let three_state = match &p.three_state {
                Some(f) => Some(table(f)?),
                None => None,
            };
            outputs.push((p.name.clone(), function, three_state));
        }
    }
    outputs.sort_by(|a, b| a.0.cmp(&b.0));
    let seq = match &m.seq {
        Some(s) => {
            let opt = |f: &Option<Function>| -> Result<Table, NoFamily> {
                match f {
                    Some(f) => Ok(Some(table(f)?)),
                    None => Ok(None),
                }
            };
            let tables = vec![
                opt(&s.clocked_on)?,
                opt(&s.next_state)?,
                opt(&s.clear)?,
                opt(&s.preset)?,
            ];
            let kind = match s.kind {
                SeqKind::Flop => 0,
                SeqKind::Latch => 1,
                SeqKind::ClockGate => 2,
            };
            Some((kind, tables, s.clock_gate))
        }
        None => None,
    };
    Ok(Some(FamilyKey { pins, outputs, seq }))
}

fn footprint_key(m: &Master) -> FootprintKey {
    let mut pins: Vec<_> = m
        .pins
        .iter()
        .map(|p| {
            let mut shapes = p
                .shapes
                .iter()
                .map(|s| {
                    (
                        s.layer.raw(),
                        (s.rect.lo.x, s.rect.lo.y),
                        (s.rect.hi.x, s.rect.hi.y),
                    )
                })
                .collect::<Vec<ShapeKey>>();
            shapes.sort_unstable();
            (p.name.clone(), shapes)
        })
        .collect();
    pins.sort_by(|a, b| a.0.cmp(&b.0));
    FootprintKey {
        size: (m.size.x, m.size.y),
        site: m.site.map(craft_core::id::SiteId::raw),
        pins,
    }
}

/// The index of a master as a `LibCellId` value.
fn cell_id(i: usize) -> u32 {
    let Ok(i) = u32::try_from(i) else {
        panic!("a compiled library holds fewer than 2^32 masters");
    };
    i
}

/// Sets `family` and `footprint` of every master and returns the groups, and the Liberty masters
/// that have no family with the reason.
///
/// Cell families group masters with the same logic function and pin map. Footprint classes
/// group masters with the same size, site and pin shapes; every master, physical-only ones
/// included, is in one. Both lists are numbered by the first member's `LibCellId`, and members
/// ascend. `masters` must be sorted by name, so the `LibCellId` of a master is its index.
///
/// # Panics
///
/// Panics when there are 2^32 masters or more.
pub(crate) fn assign(
    masters: &mut [Master],
) -> (Vec<Family>, Vec<Footprint>, Vec<(LibCellId, NoFamily)>) {
    let mut families: Vec<Family> = Vec::new();
    let mut footprints: Vec<Footprint> = Vec::new();
    let mut skipped: Vec<(LibCellId, NoFamily)> = Vec::new();
    let mut fam_index: HashMap<FamilyKey, FamilyId> = HashMap::new();
    let mut fp_index: HashMap<FootprintKey, FootprintId> = HashMap::new();
    for (i, m) in masters.iter_mut().enumerate() {
        let cell = LibCellId::new(cell_id(i));
        m.family = match family_key(m) {
            Ok(Some(key)) => {
                let next = FamilyId::new(cell_id(fam_index.len()));
                let f = *fam_index.entry(key).or_insert(next);
                if f == next {
                    families.push(Family {
                        members: Vec::new(),
                    });
                }
                families[f.index()].members.push(cell);
                Some(f)
            }
            Ok(None) => None,
            Err(reason) => {
                skipped.push((cell, reason));
                None
            }
        };
        let next = FootprintId::new(cell_id(fp_index.len()));
        let f = *fp_index.entry(footprint_key(m)).or_insert(next);
        if f == next {
            footprints.push(Footprint {
                members: Vec::new(),
            });
        }
        footprints[f.index()].members.push(cell);
        m.footprint = f;
    }
    (families, footprints, skipped)
}

/// Reports `LB0028`, folded per reason, naming the first master of each reason.
pub(crate) fn report(masters: &[Master], skipped: &[(LibCellId, NoFamily)], ctx: &mut Ctx) {
    for &(cell, reason) in skipped {
        let name = masters.get(cell.index()).map_or("?", |m| m.name.as_str());
        ctx.fold(
            LB0028,
            reason.key(),
            &format!("cell `{name}` gets no family: {}", reason.text()),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use craft_core::geom::{Point, Rect};
    use craft_core::id::{FootprintId, LayerId, LibCellId, SiteId};
    use craft_db::library::PinDirection::{Input, Output};
    use craft_db::library::PinUse::{Ground, Power, Signal};
    use craft_db::library::{
        FnVar, Function, GateEdge, GateTest, MasterClass, MasterPin, Sequential, Shape, Symmetry,
    };

    use super::*;

    const UNSET: FootprintId = FootprintId::new(u32::MAX);

    fn shape(x: i32) -> Shape {
        Shape {
            mask: None,
            layer: LayerId::new(0),
            rect: Rect {
                lo: Point { x, y: 0 },
                hi: Point { x: x + 10, y: 10 },
            },
        }
    }

    fn pin(
        name: &str,
        direction: craft_db::library::PinDirection,
        f: Option<Function>,
    ) -> MasterPin {
        MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: name.to_string(),
            direction,
            use_: Signal,
            cap_ff: 1.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            max_fanout: None,
            fanout_load: None,
            function: f,
            three_state: None,
            thresholds: craft_db::library::PinThresholds::default(),
            shapes: vec![shape(0)],
            pad: None,
            antenna: craft_db::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: craft_db::library::RelatedPins::default(),
            power_down: None,
            low_power: craft_db::library::PinLowPower::default(),
            pulse: craft_db::library::PinPulse::default(),
        }
    }

    /// A one-input cell `Y = f(input)` with truth table `bits` and the given input name.
    fn gate(name: &str, input: &str, bits: u64, width: i32) -> Master {
        let mut pins = vec![
            pin(input, Input, None),
            pin(
                "Y",
                Output,
                Some(Function::TruthTable {
                    vars: vec![FnVar::Pin(0)],
                    bits,
                }),
            ),
        ];
        pins.sort_by(|a, b| a.name.cmp(&b.name));
        // `Y` sorts after `A` and `B`, so the input is pin 0.
        Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: name.to_string(),
            class: MasterClass::Core,
            size: Point { x: width, y: 100 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry::default(),
            area_um2: Some(1.0),
            has_liberty: true,
            dont_use: false,
            special: Vec::new(),
            liberty_footprint: None,
            vt_class: None,
            frame: craft_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: craft_db::library::MasterLowPower::default(),
            estimated: false,
            buses: Vec::new(),
            pins,
            obstructions: Vec::new(),
            seq: None,
            arcs: Vec::new(),
            family: None,
            footprint: UNSET,
            io: None,
        }
    }

    fn nand2(name: &str) -> Master {
        let mut m = gate(name, "A", 0b0111, 100);
        m.pins.insert(1, pin("B", Input, None));
        m.pins[2].function = Some(Function::TruthTable {
            vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
            bits: 0b0111,
        });
        m
    }

    /// A clock gate on the pins of `nand2`: clock `A`, enable `B`, out `Y`, with a function on `Y`.
    fn clock_gate(name: &str, edge: GateEdge) -> Master {
        let mut m = nand2(name);
        m.seq = Some(Sequential {
            kind: SeqKind::ClockGate,
            clocked_on: None,
            next_state: None,
            clear: None,
            preset: None,
            clocked_on_also: None,
            clear_preset_var1: None,
            clear_preset_var2: None,
            clock_gate: Some(ClockGate {
                latch_based: false,
                edge,
                test: GateTest::Absent,
                observability: false,
                clock: 0,
                enable: 1,
                out: 2,
                test_pin: None,
                obs_pin: None,
            }),
            scan: None,
        });
        m
    }

    #[test]
    fn clock_gates_differing_in_the_edge_are_not_one_family() {
        let mut ms = vec![
            clock_gate("g_pos_1", GateEdge::Rising),
            clock_gate("g_pos_2", GateEdge::Rising),
            clock_gate("g_neg_1", GateEdge::Falling),
        ];
        let (fams, _, skipped) = assign(&mut ms);
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(ms[0].family, ms[1].family);
        assert!(ms[0].family.is_some());
        assert_ne!(ms[0].family, ms[2].family);
        assert_eq!(fams.len(), 2);
    }

    #[test]
    fn drive_strengths_share_a_family() {
        let mut ms = vec![
            gate("inv_1", "A", 0b01, 100),
            gate("inv_2", "A", 0b01, 200),
            nand2("nand2_1"),
        ];
        let (fams, fps, _) = assign(&mut ms);
        let ids = |i: usize| (ms[i].family, ms[i].footprint);
        assert_eq!(ids(0).0, ids(1).0);
        assert!(ids(0).0.is_some());
        assert_ne!(ids(0).0, ids(2).0);
        assert_ne!(ids(0).1, ids(1).1);
        assert_eq!(fams.len(), 2);
        assert_eq!(fams[0].members, [LibCellId::new(0), LibCellId::new(1)]);
        assert_eq!(fams[1].members, [LibCellId::new(2)]);
        assert_eq!(fps.len(), 3);
    }

    #[test]
    fn same_geometry_shares_footprint() {
        let mut ms = vec![gate("inv_1", "A", 0b01, 100), gate("buf_1", "A", 0b10, 100)];
        let (fams, fps, _) = assign(&mut ms);
        assert_eq!(ms[0].footprint, ms[1].footprint);
        assert_ne!(ms[0].family, ms[1].family);
        assert_eq!(fams.len(), 2);
        assert_eq!(fps.len(), 1);
        assert_eq!(fps[0].members, [LibCellId::new(0), LibCellId::new(1)]);
        assert_eq!(ms[0].footprint, FootprintId::new(0));
    }

    #[test]
    fn pin_names_matter() {
        let mut ms = vec![gate("a", "A", 0b01, 100), gate("b", "B", 0b01, 100)];
        let (fams, _, _) = assign(&mut ms);
        assert_ne!(ms[0].family, ms[1].family);
        assert_eq!(fams.len(), 2);
    }

    #[test]
    fn physical_only_and_unsimulatable_have_no_family() {
        let mut fill = gate("fill_1", "A", 0b01, 100);
        fill.pins = vec![pin("VGND", Input, None), pin("VPWR", Input, None)];
        fill.pins[0].use_ = Ground;
        fill.pins[1].use_ = Power;
        fill.pins.iter_mut().for_each(|p| p.cap_ff = 0.0);
        fill.area_um2 = None;
        fill.has_liberty = false;
        let mut fill2 = fill.clone();
        fill2.name = "fill_2".to_string();
        // An output with no function (statetable cell) has no family.
        let mut table = gate("st", "A", 0b01, 100);
        table.pins[1].function = None;
        let mut ms = vec![fill, fill2, table];
        let (fams, fps, skipped) = assign(&mut ms);
        assert_eq!(skipped, [(LibCellId::new(2), NoFamily::NoFunction)]);
        let mut ctx = Ctx::new();
        report(&ms, &skipped, &mut ctx);
        let d = ctx.finish();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code().as_str(), "LB0028");
        assert!(d[0].message.contains("`st`"));
        assert!(ms.iter().all(|m| m.family.is_none()));
        assert_eq!(fams.len(), 0);
        assert_eq!(fps.len(), 2);
    }

    #[test]
    fn supply_pins_do_not_enter_the_simulation() {
        let mut a = gate("a", "A", 0b01, 100);
        let mut b = a.clone();
        b.name = "b".to_string();
        for m in [&mut a, &mut b] {
            let mut vdd = pin("VPWR", craft_db::library::PinDirection::Inout, None);
            vdd.use_ = Power;
            m.pins.push(vdd);
        }
        let mut ms = vec![a, b];
        let (fams, _, _) = assign(&mut ms);
        assert_eq!(fams.len(), 1);
        assert!(ms[0].family.is_some());
    }

    #[test]
    fn no_master_keeps_the_placeholder() {
        let mut fill = gate("fill_1", "A", 0b01, 100);
        fill.pins.clear();
        fill.area_um2 = None;
        fill.has_liberty = false;
        let mut ms = vec![gate("inv_1", "A", 0b01, 100), fill];
        let (_, fps, _) = assign(&mut ms);
        assert!(ms.iter().all(|m| m.footprint != UNSET));
        for (i, m) in ms.iter().enumerate() {
            let own = LibCellId::new(u32::try_from(i).unwrap());
            assert!(fps[m.footprint.index()].members.contains(&own));
        }
    }

    fn sky130() -> Vec<Master> {
        let mut ms = crate::electrical::tests::sky130().0.clone();
        for m in &mut ms {
            m.footprint = UNSET;
        }
        ms
    }

    fn by_name(ms: &[Master], short: &str) -> usize {
        let full = format!("sky130_fd_sc_hd__{short}");
        ms.iter().position(|m| m.name == full).unwrap()
    }

    #[test]
    fn sky130_families() {
        let mut ms = sky130();
        let (fams, _, skipped) = assign(&mut ms);
        let mut none: Vec<String> = skipped
            .iter()
            .map(|&(c, r)| format!("{} {r:?}", ms[c.index()].name))
            .collect();
        none.sort();
        // Clock gating cells: `GCLK` has no `function`, only a `clock_gating_integrated_cell`.
        let expected: Vec<String> = [
            "dlclkp_1",
            "dlclkp_2",
            "dlclkp_4",
            "sdlclkp_1",
            "sdlclkp_2",
            "sdlclkp_4",
        ]
        .iter()
        .map(|n| format!("sky130_fd_sc_hd__{n} NoFunction"))
        .collect();
        assert_eq!(none, expected);
        assert_eq!(fams.len(), 137);
        let fam = |s: &str| ms[by_name(&ms, s)].family.unwrap();
        assert_eq!(fam("inv_1"), fam("inv_2"));
        assert_eq!(fam("inv_1"), fam("inv_4"));
        assert_eq!(fam("buf_1"), fam("clkbuf_1"));
        assert_ne!(fam("inv_1"), fam("buf_1"));
        for f in &fams {
            let names = |i: LibCellId| -> Vec<String> {
                ms[i.index()].pins.iter().map(|p| p.name.clone()).collect()
            };
            let first = names(f.members[0]);
            assert!(f.members.iter().all(|&m| names(m) == first));
        }
        // Physical-only cells have no family.
        assert!(ms[by_name(&ms, "fill_1")].family.is_none());
        assert!(ms[by_name(&ms, "tap_1")].family.is_none());
    }

    #[test]
    fn sky130_footprints() {
        let mut ms = sky130();
        let (_, fps, _) = assign(&mut ms);
        assert_eq!(ms.len(), 437);
        assert_eq!(fps.len(), 434);
        let fp = |s: &str| ms[by_name(&ms, s)].footprint;
        assert_eq!(fp("fill_1"), fp("tap_1"));
        assert_eq!(fp("fill_2"), fp("tap_2"));
        assert_eq!(fp("tapvgnd_1"), fp("tapvgnd2_1"));
        assert_ne!(fp("inv_1"), fp("inv_2"));
        assert_ne!(fp("fill_1"), fp("fill_2"));
        let multi: Vec<_> = fps.iter().filter(|f| f.members.len() > 1).collect();
        assert_eq!(multi.len(), 3);
        // Every master is in exactly the class it points at.
        let mut seen = HashSet::new();
        for (c, f) in fps.iter().enumerate() {
            assert!(f.members.windows(2).all(|w| w[0] < w[1]));
            for &m in &f.members {
                assert!(seen.insert(m));
                assert_eq!(ms[m.index()].footprint.index(), c);
            }
        }
        assert_eq!(seen.len(), 437);
    }
}
