//! The I/O cell data of a library and the roles of its I/O cells.
//!
//! A role comes only from a marker that decides it alone. A cell whose markers do not decide
//! gets the list of its candidates, never a guess from its name or shape.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::model::{Library, Master, MasterClass, MasterPin, PinUse};

/// A LEF macro subclass that the library keeps (LEF/DEF 5.7, p172 and p173): the pad
/// subclasses, `COVER BUMP` and the corner subclasses of `ENDCAP`. Other subclasses are not
/// kept.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassSub {
    /// `PAD INPUT`.
    PadInput,
    /// `PAD OUTPUT`.
    PadOutput,
    /// `PAD INOUT`.
    PadInout,
    /// `PAD POWER`.
    PadPower,
    /// `PAD SPACER`.
    PadSpacer,
    /// `PAD AREAIO`.
    PadAreaIo,
    /// `COVER BUMP`.
    CoverBump,
    /// `ENDCAP TOPLEFT`.
    EndcapTopLeft,
    /// `ENDCAP TOPRIGHT`.
    EndcapTopRight,
    /// `ENDCAP BOTTOMLEFT`.
    EndcapBottomLeft,
    /// `ENDCAP BOTTOMRIGHT`.
    EndcapBottomRight,
}

impl ClassSub {
    /// The `CLASS` words of the subclass, as LEF writes them.
    #[must_use]
    pub fn lef_words(self) -> &'static str {
        match self {
            ClassSub::PadInput => "PAD INPUT",
            ClassSub::PadOutput => "PAD OUTPUT",
            ClassSub::PadInout => "PAD INOUT",
            ClassSub::PadPower => "PAD POWER",
            ClassSub::PadSpacer => "PAD SPACER",
            ClassSub::PadAreaIo => "PAD AREAIO",
            ClassSub::CoverBump => "COVER BUMP",
            ClassSub::EndcapTopLeft => "ENDCAP TOPLEFT",
            ClassSub::EndcapTopRight => "ENDCAP TOPRIGHT",
            ClassSub::EndcapBottomLeft => "ENDCAP BOTTOMLEFT",
            ClassSub::EndcapBottomRight => "ENDCAP BOTTOMRIGHT",
        }
    }
}

/// The I/O data of a cell master: its LEF subclass and the Liberty cell flags of a pad cell. A
/// master has it when it has a kept subclass or a Liberty pad flag.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each Liberty cell attribute"
)]
pub struct MasterIo {
    /// The LEF subclass, when the library keeps it.
    pub sub: Option<ClassSub>,
    /// Liberty `pad_cell`.
    pub pad_cell: bool,
    /// Liberty `is_filler_cell`.
    pub is_filler_cell: bool,
    /// Liberty `dont_touch`.
    pub dont_touch: bool,
    /// The bond pad count: the sum of the cell attributes that a Liberty `define_cell_area`
    /// types as `pad_slots`.
    pub bond_pads: Option<u32>,
}

/// The Liberty pad data of a pin of an I/O cell (a cell with [`MasterIo`]). It holds what the
/// roles and the I/O steps need; the names are those of the Liberty file. The supply pins and
/// the related pins of a cell are [`super::MasterPin::supply`] and
/// [`super::MasterPin::related`], for every cell.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq)]
pub struct PinPad {
    /// Liberty `is_pad`: the pin (or supply pin) is the pad.
    pub is_pad: bool,
    /// Liberty `drive_current` in mA.
    pub drive_current_ma: Option<f64>,
    /// Liberty `input_voltage`: the group of that name of the same Liberty file. Its values are
    /// `None` when the file has no such group.
    pub input_voltage: Option<InputLevels>,
    /// Liberty `output_voltage`: the group of that name of the same Liberty file. Its values are
    /// `None` when the file has no such group.
    pub output_voltage: Option<OutputLevels>,
    /// The index, in the build, of the Liberty file this data comes from. A supply name and its
    /// voltage mean the same supply only inside one file.
    pub source: u32,
}

/// An `input_voltage` group, in volts. A value the group does not give is `None`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct InputLevels {
    /// The group name.
    pub name: String,
    /// `vil`.
    pub vil: Option<f64>,
    /// `vih`.
    pub vih: Option<f64>,
    /// `vimin`.
    pub vimin: Option<f64>,
    /// `vimax`.
    pub vimax: Option<f64>,
}

/// An `output_voltage` group, in volts. A value the group does not give is `None`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct OutputLevels {
    /// The group name.
    pub name: String,
    /// `vol`.
    pub vol: Option<f64>,
    /// `voh`.
    pub voh: Option<f64>,
    /// `vomin`.
    pub vomin: Option<f64>,
    /// `vomax`.
    pub vomax: Option<f64>,
}

/// The role of an I/O cell.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum IoRole {
    /// A pad that carries a signal.
    SignalPad,
    /// A pad that carries a supply.
    SupplyPad,
    /// A corner of the ring.
    Corner,
    /// A filler between pads.
    Filler,
    /// A bond pad.
    BondPad,
    /// A bump.
    Bump,
    /// A break between supply domains.
    Break,
}

/// The role of a cell: decided by one marker, or a list of candidates that the markers do not
/// tell apart.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Decided.
    Decided(IoRole),
    /// Not decided: the candidates, in the order of [`IoRole`].
    Ambiguous(Vec<IoRole>),
}

/// The supply domain of a rail.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    /// The core: a candidate for a rail that no marker puts in the I/O ring. No marker decides
    /// it alone, so a rail never has this domain decided.
    Core,
    /// The I/O ring: a rail that an `is_pad` pin of a signal pad is powered from.
    Io,
}

/// Power or ground.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Polarity {
    /// A power rail.
    Power,
    /// A ground rail.
    Ground,
}

/// The supply that a supply pad provides, from its `is_pad` pin.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct PadSupply {
    /// The pad pin (a LEF power or ground pin, marked `is_pad` in Liberty).
    pub pin: String,
    /// Power or ground, from the LEF `USE` of the pin.
    pub polarity: Polarity,
    /// The rail: the pin itself when it is a Liberty `pg_pin`. `None` for a Liberty `pin`, whose
    /// related pin is not a statement of what the pad connects (the pinned sky130 files relate
    /// the pad pin of a ground pad to another rail than its own).
    pub rail: Option<String>,
    /// The Liberty `related_power_pin` (for power) or `related_ground_pin` (for ground) of a
    /// Liberty `pin` marked as the pad.
    pub related: Option<String>,
    /// The domain when it is decided: `Some(Io)` when an `is_pad` pin of a signal pad is powered
    /// from a supply of the same identity (`voltage_name` and its `voltage_map` voltage); `None`
    /// when no marker decides (the candidates are then core and I/O).
    pub domain: Option<Domain>,
    /// The voltage of the rail in volts, when `voltage_map` gives it.
    pub volts: Option<f64>,
}

/// One I/O cell of a library with its role.
#[derive(Debug, Clone, PartialEq)]
pub struct IoCell {
    /// The index of the master in `Library::masters`.
    pub master: usize,
    /// The role.
    pub role: Role,
    /// The supplies a supply pad provides, when Liberty marks its pad pins.
    pub supplies: Vec<PadSupply>,
    /// For a supply pad without a Liberty pad marker: the power and ground pins of the LEF,
    /// among which the supply is not decided.
    pub supply_candidates: Vec<String>,
}

/// The `is_pad` pins of a master by whether LEF calls them supply pins.
fn pad_pins(m: &Master) -> (bool, bool) {
    let mut signal = false;
    let mut supply = false;
    for p in &m.pins {
        if p.pad.as_ref().is_some_and(|d| d.is_pad) {
            if matches!(p.use_, PinUse::Power | PinUse::Ground) {
                supply = true;
            } else {
                signal = true;
            }
        }
    }
    (signal, supply)
}

/// The identity of the supply of a `pg_pin`: the Liberty file `source` of its cell, its
/// `voltage_name` and its voltage, which comes from `voltage_map` of that file. `None` for a
/// pin that is no `pg_pin` or has not both: it does not name a supply.
fn supply_identity(source: u32, p: &MasterPin) -> Option<(u32, &str, u64)> {
    let s = p.supply.as_ref()?;
    Some((source, s.voltage_name.as_deref()?, s.volts?.to_bits()))
}

fn role_of(m: &Master) -> Option<Role> {
    use ClassSub::{
        CoverBump, EndcapBottomLeft, EndcapBottomRight, EndcapTopLeft, EndcapTopRight, PadAreaIo,
        PadInout, PadInput, PadOutput, PadPower, PadSpacer,
    };
    let sub = m.io.as_ref().and_then(|i| i.sub);
    Some(match (sub, m.class) {
        (Some(PadInput | PadOutput | PadInout), _) => Role::Decided(IoRole::SignalPad),
        (Some(PadPower), _) => Role::Decided(IoRole::SupplyPad),
        (Some(CoverBump), _) => Role::Decided(IoRole::Bump),
        (Some(EndcapTopLeft | EndcapTopRight | EndcapBottomLeft | EndcapBottomRight), _) => {
            Role::Decided(IoRole::Corner)
        }
        (Some(PadSpacer), _) => {
            Role::Ambiguous(vec![IoRole::Corner, IoRole::Filler, IoRole::Break])
        }
        (Some(PadAreaIo) | None, MasterClass::Pad) => match pad_pins(m) {
            (true, false) => Role::Decided(IoRole::SignalPad),
            (false, true) => Role::Decided(IoRole::SupplyPad),
            // No pin is marked as a pad pin: no marker says what the cell is, so it may be any
            // cell of the ring (a pad whose Liberty file has no pad data, a corner drawn as a
            // plain pad).
            (false, false) => Role::Ambiguous(vec![
                IoRole::SignalPad,
                IoRole::SupplyPad,
                IoRole::Corner,
                IoRole::Filler,
                IoRole::Break,
            ]),
            _ => Role::Ambiguous(vec![IoRole::SignalPad, IoRole::SupplyPad]),
        },
        (None, MasterClass::Cover) => Role::Ambiguous(vec![IoRole::BondPad]),
        _ => return None,
    })
}

impl Master {
    /// The role of the master when it is an I/O cell, as [`Library::io_cells`] decides it: `None`
    /// for a master that is not one.
    #[must_use]
    pub fn io_role(&self) -> Option<Role> {
        role_of(self)
    }
}

impl Library {
    /// The I/O cells of the library, in master order, with their roles: every cell of class
    /// `PAD`, every `COVER` cell and every `ENDCAP` cell with a corner subclass.
    ///
    /// A supply pad lists the supplies its Liberty `is_pad` pins provide. The domain of a rail
    /// is the I/O ring when an `is_pad` pin of a signal pad of this library is powered from it
    /// (`related_power_pin`) or referenced to it (`related_ground_pin`); no other marker
    /// decides a domain, so any other rail has none.
    #[must_use]
    pub fn io_cells(&self) -> Vec<IoCell> {
        // The supplies of the I/O ring, by identity: the Liberty file, the `voltage_name` and the
        // voltage that its `voltage_map` gives it. A pin name means a supply only inside its own cell.
        let mut io_supplies: Vec<(u32, &str, u64)> = Vec::new();
        for m in &self.masters {
            if role_of(m) != Some(Role::Decided(IoRole::SignalPad)) {
                continue;
            }
            for p in &m.pins {
                let Some(d) = p.pad.as_ref().filter(|d| d.is_pad) else {
                    continue;
                };
                for related in [p.related.power, p.related.ground].into_iter().flatten() {
                    let id = m
                        .pins
                        .get(usize::from(related))
                        .and_then(|q| supply_identity(d.source, q));
                    io_supplies.extend(id);
                }
            }
        }
        let mut out = Vec::new();
        for (i, m) in self.masters.iter().enumerate() {
            let Some(role) = role_of(m) else { continue };
            let mut supplies = Vec::new();
            let mut supply_candidates = Vec::new();
            if role == Role::Decided(IoRole::SupplyPad) {
                for p in &m.pins {
                    let polarity = match p.use_ {
                        PinUse::Power => Polarity::Power,
                        PinUse::Ground => Polarity::Ground,
                        _ => continue,
                    };
                    let Some(d) = p.pad.as_ref().filter(|d| d.is_pad) else {
                        supply_candidates.push(p.name.clone());
                        continue;
                    };
                    // A `pg_pin` marked as the pad is the rail. For a `pin` the related pin is
                    // kept by name and decides nothing.
                    let is_rail = p.supply.is_some();
                    let rail = is_rail.then(|| p.name.clone());
                    let related = if is_rail {
                        None
                    } else {
                        match polarity {
                            Polarity::Power => p.related.power,
                            Polarity::Ground => p.related.ground,
                        }
                        .and_then(|i| m.pins.get(usize::from(i)))
                        .map(|q| q.name.clone())
                    };
                    let domain = supply_identity(d.source, p)
                        .is_some_and(|id| io_supplies.contains(&id))
                        .then_some(Domain::Io);
                    let volts = p.supply.as_ref().and_then(|s| s.volts);
                    supplies.push(PadSupply {
                        pin: p.name.clone(),
                        polarity,
                        rail,
                        related,
                        domain,
                        volts,
                    });
                }
                if !supplies.is_empty() {
                    supply_candidates.clear();
                }
            }
            out.push(IoCell {
                master: i,
                role,
                supplies,
                supply_candidates,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use craft_core::geom::Point;
    use craft_core::id::FootprintId;

    use super::*;
    use crate::library::{
        DelayKind, DesignRules, MasterPin, PinDirection, PinThresholds, RouteRules, Symmetry,
        Thresholds, WireLoads,
    };

    type Row<'a> = (
        &'a str,
        Polarity,
        Option<&'a str>,
        Option<&'a str>,
        Option<Domain>,
    );

    fn pin(name: &str, use_: PinUse, pad: Option<PinPad>) -> MasterPin {
        MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: name.to_owned(),
            direction: PinDirection::Inout,
            use_,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            function: None,
            three_state: None,
            shapes: Vec::new(),
            thresholds: PinThresholds::default(),
            max_fanout: None,
            fanout_load: None,
            pad,
            antenna: crate::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: crate::library::RelatedPins::default(),
            power_down: None,
            low_power: crate::library::PinLowPower::default(),
            pulse: crate::library::PinPulse::default(),
        }
    }

    /// A `pg_pin` of the supply `voltage_name` at `volts`, marked as the pad when `is_pad`, in
    /// the Liberty file `source`.
    fn rail(name: &str, use_: PinUse, voltage_name: Option<&str>, volts: Option<f64>) -> MasterPin {
        let mut p = pin(name, use_, None);
        p.supply = Some(crate::library::PinSupply {
            pg_type: crate::library::PgType::PrimaryPower,
            voltage_name: voltage_name.map(str::to_owned),
            volts,
            pg_function: None,
            switch_function: None,
            related_bias: None,
            std_cell_main_rail: false,
            direction: None,
            permit_power_down: None,
        });
        p
    }

    fn marked(mut p: MasterPin, source: u32) -> MasterPin {
        p.pad = Some(PinPad {
            is_pad: true,
            source,
            ..PinPad::default()
        });
        p
    }

    fn pad(is_pad: bool) -> PinPad {
        PinPad {
            is_pad,
            ..PinPad::default()
        }
    }

    fn master(
        name: &str,
        class: MasterClass,
        sub: Option<ClassSub>,
        pins: Vec<MasterPin>,
    ) -> Master {
        Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: name.to_owned(),
            class,
            size: Point { x: 1000, y: 2000 },
            site: None,
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: false,
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: Vec::new(),
            pins,
            obstructions: Vec::new(),
            seq: None,
            arcs: Vec::new(),
            family: None,
            footprint: FootprintId::new(0),
            io: sub.map(|s| MasterIo {
                sub: Some(s),
                ..MasterIo::default()
            }),
            frame: crate::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: crate::library::MasterLowPower::default(),
        }
    }

    fn library(mut masters: Vec<Master>) -> Library {
        masters.sort_by(|a, b| a.name.cmp(&b.name));
        Library {
            fixed_mask: false,
            mask_shift: Vec::new(),
            rcx_rules: None,
            rc_model: None,
            extra: crate::library::LibraryExtra::default(),
            name: "t".to_owned(),
            dbu_per_micron: 1000,
            manufacturing_grid: 1,
            delay: DelayKind::Liberty,
            ref_slew: None,
            inputs: Vec::new(),
            layers: Vec::new(),
            sites: Vec::new(),
            masters,
            families: Vec::new(),
            footprints: Vec::new(),
            thresholds: Thresholds::default(),
            source_units: None,
            route: RouteRules::default(),
            design_rules: DesignRules::default(),
            wire_loads: WireLoads::default(),
            nom_voltage_v: None,
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
        }
    }

    fn roles(lib: &Library) -> Vec<(String, Role)> {
        lib.io_cells()
            .into_iter()
            .map(|c| (lib.masters[c.master].name.clone(), c.role))
            .collect()
    }

    #[test]
    fn a_marker_that_decides_alone_gives_the_role() {
        let lib = library(vec![
            master("in", MasterClass::Pad, Some(ClassSub::PadInput), vec![]),
            master("out", MasterClass::Pad, Some(ClassSub::PadOutput), vec![]),
            master("io", MasterClass::Pad, Some(ClassSub::PadInout), vec![]),
            master("pw", MasterClass::Pad, Some(ClassSub::PadPower), vec![]),
            master(
                "bump",
                MasterClass::Cover,
                Some(ClassSub::CoverBump),
                vec![],
            ),
            master(
                "tl",
                MasterClass::Endcap,
                Some(ClassSub::EndcapTopLeft),
                vec![],
            ),
            master(
                "br",
                MasterClass::Endcap,
                Some(ClassSub::EndcapBottomRight),
                vec![],
            ),
            master("core", MasterClass::Core, None, vec![]),
            master("row_end", MasterClass::Endcap, None, vec![]),
        ]);
        let got = roles(&lib);
        let decided = |n: &str, r: IoRole| (n.to_owned(), Role::Decided(r));
        assert_eq!(
            got,
            [
                decided("br", IoRole::Corner),
                decided("bump", IoRole::Bump),
                decided("in", IoRole::SignalPad),
                decided("io", IoRole::SignalPad),
                decided("out", IoRole::SignalPad),
                decided("pw", IoRole::SupplyPad),
                decided("tl", IoRole::Corner),
            ]
        );
    }

    #[test]
    fn a_marker_that_does_not_decide_lists_its_candidates() {
        let lib = library(vec![
            master(
                "spacer",
                MasterClass::Pad,
                Some(ClassSub::PadSpacer),
                vec![],
            ),
            master("cover", MasterClass::Cover, None, vec![]),
            master(
                "plain",
                MasterClass::Pad,
                None,
                vec![pin("p", PinUse::Signal, None)],
            ),
            master("area", MasterClass::Pad, Some(ClassSub::PadAreaIo), vec![]),
        ]);
        let want = |n: &str, v: &[IoRole]| (n.to_owned(), Role::Ambiguous(v.to_vec()));
        // A pad with no pad pin marked in Liberty may be any cell of the ring.
        let ring = [
            IoRole::SignalPad,
            IoRole::SupplyPad,
            IoRole::Corner,
            IoRole::Filler,
            IoRole::Break,
        ];
        assert_eq!(
            roles(&lib),
            [
                want("area", &ring),
                want("cover", &[IoRole::BondPad]),
                want("plain", &ring),
                want("spacer", &[IoRole::Corner, IoRole::Filler, IoRole::Break]),
            ]
        );
    }

    #[test]
    fn an_is_pad_pin_decides_a_pad_without_a_subclass() {
        let lib = library(vec![
            master(
                "sig",
                MasterClass::Pad,
                None,
                vec![pin("p", PinUse::Signal, Some(pad(true)))],
            ),
            master(
                "sup",
                MasterClass::Pad,
                None,
                vec![pin("v", PinUse::Power, Some(pad(true)))],
            ),
            master(
                "both",
                MasterClass::Pad,
                None,
                vec![
                    pin("p", PinUse::Signal, Some(pad(true))),
                    pin("v", PinUse::Power, Some(pad(true))),
                ],
            ),
            master(
                "unmarked",
                MasterClass::Pad,
                None,
                vec![pin("p", PinUse::Signal, Some(pad(false)))],
            ),
        ]);
        let both = Role::Ambiguous(vec![IoRole::SignalPad, IoRole::SupplyPad]);
        let ring = Role::Ambiguous(vec![
            IoRole::SignalPad,
            IoRole::SupplyPad,
            IoRole::Corner,
            IoRole::Filler,
            IoRole::Break,
        ]);
        assert_eq!(
            roles(&lib),
            [
                ("both".to_owned(), both),
                ("sig".to_owned(), Role::Decided(IoRole::SignalPad)),
                ("sup".to_owned(), Role::Decided(IoRole::SupplyPad)),
                ("unmarked".to_owned(), ring),
            ]
        );
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one table of cells and its assertions"
    )]
    fn the_io_domain_is_a_rail_a_signal_pad_pin_is_powered_from() {
        // The signal pad names its supply pin `p` (index 0); the supply is `IO` at 3.3 V.
        let mut sig_pad = marked(pin("pad", PinUse::Signal, None), 0);
        sig_pad.related.power = Some(0);
        let signal = master(
            "sig",
            MasterClass::Pad,
            Some(ClassSub::PadInout),
            vec![rail("p", PinUse::Power, Some("IO"), Some(3.3)), sig_pad],
        );
        // Another cell uses the pin name `p` for a different supply, and a third calls the
        // I/O supply `q`: only the identity decides, never the pin name.
        let supply = |name: &str, pin_name: &str, supply: &str, volts: f64| {
            master(
                name,
                MasterClass::Pad,
                Some(ClassSub::PadPower),
                vec![marked(
                    rail(pin_name, PinUse::Power, Some(supply), Some(volts)),
                    0,
                )],
            )
        };
        let lib = library(vec![
            signal,
            supply("iovdd", "q", "IO", 3.3),
            supply("vdd", "p", "CORE", 1.0),
            supply("other_volts", "p", "IO", 1.8),
            master(
                "other_file",
                MasterClass::Pad,
                Some(ClassSub::PadPower),
                vec![marked(rail("q", PinUse::Power, Some("IO"), Some(3.3)), 1)],
            ),
            master(
                "noname",
                MasterClass::Pad,
                Some(ClassSub::PadPower),
                vec![marked(rail("q", PinUse::Power, None, Some(3.3)), 0)],
            ),
            master(
                "bare",
                MasterClass::Pad,
                Some(ClassSub::PadPower),
                vec![pin("VCC", PinUse::Power, None)],
            ),
        ]);
        let cells = lib.io_cells();
        let by = |n: &str| {
            cells
                .iter()
                .find(|c| lib.masters[c.master].name == n)
                .unwrap()
        };
        let io = &by("iovdd").supplies;
        assert_eq!(io.len(), 1);
        assert_eq!(io[0].rail.as_deref(), Some("q"));
        assert_eq!(io[0].domain, Some(Domain::Io));
        assert_eq!(io[0].polarity, Polarity::Power);
        assert_eq!(io[0].volts, Some(3.3));
        let core = &by("vdd").supplies;
        assert_eq!(
            core[0].domain, None,
            "a pin named like the signal pad's supply pin is another supply"
        );
        assert_eq!(
            by("other_volts").supplies[0].domain,
            None,
            "the same supply name at another voltage is another supply"
        );
        assert_eq!(
            by("other_file").supplies[0].domain,
            None,
            "the same supply name and voltage in another Liberty file is another supply"
        );
        assert_eq!(
            by("noname").supplies[0].domain,
            None,
            "a pg_pin without a voltage_name names no supply"
        );
        let bare = by("bare");
        assert_eq!(bare.supplies.len(), 0);
        assert_eq!(bare.supply_candidates, ["VCC"]);
    }

    #[test]
    fn a_signal_pin_marked_as_the_pad_keeps_its_related_pin_and_decides_no_rail() {
        let mut up = marked(pin("VDDIO_PAD", PinUse::Power, None), 0);
        up.related.power = Some(0);
        let mut down = marked(pin("VSSD_PAD", PinUse::Ground, None), 0);
        down.related.ground = Some(1);
        let lib = library(vec![master(
            "pw",
            MasterClass::Pad,
            Some(ClassSub::PadPower),
            vec![
                rail("VDDIO", PinUse::Power, Some("IO"), Some(3.3)),
                rail("VSSD", PinUse::Ground, Some("SS"), Some(0.0)),
                up,
                down,
            ],
        )]);
        let c = &lib.io_cells()[0];
        let rails: Vec<Row<'_>> = c
            .supplies
            .iter()
            .map(|s| {
                (
                    s.pin.as_str(),
                    s.polarity,
                    s.rail.as_deref(),
                    s.related.as_deref(),
                    s.domain,
                )
            })
            .collect();
        assert_eq!(
            rails,
            [
                ("VDDIO_PAD", Polarity::Power, None, Some("VDDIO"), None),
                ("VSSD_PAD", Polarity::Ground, None, Some("VSSD"), None),
            ]
        );
    }
}
