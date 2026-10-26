//! The constraint model: timing commands as typed data, in file order.
//!
//! A reader (such as the SDC reader) turns each command into a [`Constraint`] and keeps
//! object queries unresolved. A timing step resolves them against the design with the
//! rules of the command. Values are in the units of the file; a [`Cmd::SetUnits`] records
//! what the file declared.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The constraints of a design: the files they came from and the commands, in order.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
pub struct Constraints {
    /// The constraint files, in the order they were added.
    pub files: Vec<String>,
    /// The commands of all files, in the order they were added and then in file order.
    pub cmds: Vec<Constraint>,
}

/// One command with its place in a file.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Constraint {
    /// The index into [`Constraints::files`].
    pub file: u32,
    /// Where the command is in that file.
    pub at: SrcSpan,
    /// The command.
    pub cmd: Cmd,
}

/// A byte range in a constraint file.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub struct SrcSpan {
    /// The first byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

/// What an object query looks for.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum QueryKind {
    /// Ports of the top module.
    Ports,
    /// Pins of instances.
    Pins,
    /// Instances.
    Cells,
    /// Nets.
    Nets,
    /// Clocks.
    Clocks,
    /// All input ports.
    AllInputs,
    /// All output ports.
    AllOutputs,
    /// All sequential cells or their pins.
    AllRegisters,
}

/// What a register query returns.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum RegisterResult {
    /// The cells.
    Cells,
    /// The data pins.
    DataPins,
    /// The clock pins.
    ClockPins,
    /// The output pins.
    OutputPins,
}

/// An object query as written in the file, not resolved.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Query {
    /// What the query looks for.
    pub kind: QueryKind,
    /// The name patterns. Empty for the `all_*` kinds.
    pub patterns: Vec<String>,
    /// The patterns are regular expressions.
    pub regexp: bool,
    /// Names match without regard to case.
    pub nocase: bool,
    /// The patterns match across the hierarchy.
    pub hierarchical: bool,
    /// For a register query: only registers on these clocks.
    pub reg_clocks: Vec<String>,
    /// For a register query: what to return. `None` is the default of the command.
    pub reg_result: Option<RegisterResult>,
    /// Where the query is in the file.
    pub at: SrcSpan,
}

/// An object argument of a command.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum ObjSpec {
    /// An object query.
    Query(Query),
    /// A bare name. The timing step resolves it by the rules of the command.
    Name {
        /// The name as written.
        text: String,
        /// Where the name is in the file.
        at: SrcSpan,
    },
}

/// Which of minimum and maximum a value applies to.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum MinMax {
    /// Both.
    Both,
    /// Minimum.
    Min,
    /// Maximum.
    Max,
}

/// Which transition a value applies to.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum RiseFall {
    /// Both.
    Both,
    /// Rising.
    Rise,
    /// Falling.
    Fall,
}

/// Which check a value applies to.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum SetupHold {
    /// Both.
    Both,
    /// Setup.
    Setup,
    /// Hold.
    Hold,
}

/// Which path timing a value applies to.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum EarlyLate {
    /// Both.
    Both,
    /// Early.
    Early,
    /// Late.
    Late,
}

/// The reference of a multicycle path.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum StartEnd {
    /// The start of the path.
    Start,
    /// The end of the path.
    End,
}

/// The direction of an I/O delay.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum IoDir {
    /// An input delay.
    Input,
    /// An output delay.
    Output,
}

/// What a load value is the capacitance of.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum LoadKind {
    /// The whole net.
    Total,
    /// The pins of the net.
    Pin,
    /// The wire of the net.
    Wire,
}

/// How clock groups exclude each other.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum GroupKind {
    /// No path between the groups is timed.
    Asynchronous,
    /// The clocks are never active together, by logic.
    LogicallyExclusive,
    /// The clocks are never active together, by the board or the chip.
    PhysicallyExclusive,
}

/// A unit declared by `set_units`: a multiplier and a unit name, as `1 ns` or `0.1 pF`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Unit {
    /// The multiplier.
    pub multiplier: f64,
    /// The unit name, with the prefix.
    pub unit: String,
}

/// The `-from`, `-to` and `-through` of an exception.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct PathSpec {
    /// The start points.
    pub from: Vec<ObjSpec>,
    /// The end points.
    pub to: Vec<ObjSpec>,
    /// One list per `-through`, in order.
    pub through: Vec<Vec<ObjSpec>>,
}

/// Clocks with the edge they are used at.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct ClockSel {
    /// The edge of the clocks.
    pub edge: RiseFall,
    /// The clocks.
    pub clocks: Vec<ObjSpec>,
}

/// One constraint command.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum Cmd {
    /// `current_design`.
    CurrentDesign {
        /// The design name.
        name: String,
    },
    /// `set_units`.
    SetUnits {
        /// The time unit.
        time: Option<Unit>,
        /// The capacitance unit.
        capacitance: Option<Unit>,
        /// The resistance unit.
        resistance: Option<Unit>,
        /// The voltage unit.
        voltage: Option<Unit>,
        /// The current unit.
        current: Option<Unit>,
        /// The power unit.
        power: Option<Unit>,
    },
    /// `create_clock`.
    CreateClock {
        /// The clock name, or none to take the name of the first source.
        name: Option<String>,
        /// The period.
        period: f64,
        /// The edge times, or none for a 50 percent duty cycle.
        waveform: Option<Vec<f64>>,
        /// The source ports or pins. Empty for a virtual clock.
        sources: Vec<ObjSpec>,
        /// Add the clock to the sources instead of replacing earlier ones.
        add: bool,
    },
    /// `create_generated_clock`.
    CreateGeneratedClock {
        /// The clock name.
        name: Option<String>,
        /// The source pin of the master clock.
        source: Vec<ObjSpec>,
        /// The master clock name.
        master: Option<String>,
        /// The division factor.
        divide_by: Option<u32>,
        /// The multiplication factor.
        multiply_by: Option<u32>,
        /// The edges of the master clock that make the edges of this clock.
        edges: Option<Vec<u32>>,
        /// The clock is inverted.
        invert: bool,
        /// Add the clock instead of replacing earlier ones.
        add: bool,
        /// The pins or ports the clock is on.
        targets: Vec<ObjSpec>,
    },
    /// `set_clock_latency`.
    SetClockLatency {
        /// The latency.
        value: f64,
        /// A source latency.
        source: bool,
        /// The transition.
        rf: RiseFall,
        /// Minimum or maximum.
        mm: MinMax,
        /// Early or late.
        el: EarlyLate,
        /// The clocks.
        clocks: Vec<ObjSpec>,
        /// The pins or ports.
        objects: Vec<ObjSpec>,
    },
    /// `set_clock_uncertainty`.
    SetClockUncertainty {
        /// The uncertainty.
        value: f64,
        /// The check.
        sh: SetupHold,
        /// The launch clocks of an inter-clock uncertainty.
        from: Option<ClockSel>,
        /// The capture clocks of an inter-clock uncertainty.
        to: Option<ClockSel>,
        /// The pins or ports of a simple uncertainty.
        objects: Vec<ObjSpec>,
    },
    /// `set_clock_groups`.
    SetClockGroups {
        /// The name of the group set.
        name: Option<String>,
        /// How the groups exclude each other.
        kind: GroupKind,
        /// The groups, each a list of clocks.
        groups: Vec<Vec<ObjSpec>>,
        /// Paths between the groups are still timed.
        allow_paths: bool,
    },
    /// `set_input_delay` or `set_output_delay`.
    SetIoDelay {
        /// Input or output.
        dir: IoDir,
        /// The delay.
        value: f64,
        /// The reference clock.
        clock: Option<ObjSpec>,
        /// The delay is relative to the falling clock edge.
        clock_fall: bool,
        /// Add the delay to earlier ones instead of replacing them.
        add_delay: bool,
        /// The transition.
        rf: RiseFall,
        /// Minimum or maximum.
        mm: MinMax,
        /// The ports.
        ports: Vec<ObjSpec>,
    },
    /// `set_load`.
    SetLoad {
        /// The capacitance.
        value: f64,
        /// Minimum or maximum.
        mm: MinMax,
        /// What the capacitance is of.
        kind: LoadKind,
        /// The ports or nets.
        objects: Vec<ObjSpec>,
    },
    /// `set_driving_cell`.
    SetDrivingCell {
        /// The library cell name.
        lib_cell: String,
        /// The library name.
        library: Option<String>,
        /// The output pin of the cell.
        pin: Option<String>,
        /// The input pin of the cell the arc starts at.
        from_pin: Option<String>,
        /// The transition.
        rf: RiseFall,
        /// Minimum or maximum.
        mm: MinMax,
        /// The rising input transition time.
        input_transition_rise: Option<f64>,
        /// The falling input transition time.
        input_transition_fall: Option<f64>,
        /// The ports.
        ports: Vec<ObjSpec>,
    },
    /// `set_input_transition`.
    SetInputTransition {
        /// The transition time.
        value: f64,
        /// The transition.
        rf: RiseFall,
        /// Minimum or maximum.
        mm: MinMax,
        /// The ports.
        ports: Vec<ObjSpec>,
    },
    /// `set_false_path`.
    SetFalsePath {
        /// The check.
        sh: SetupHold,
        /// The transition at the end point.
        rf: RiseFall,
        /// The paths.
        path: PathSpec,
    },
    /// `set_multicycle_path`.
    SetMulticyclePath {
        /// The number of cycles.
        multiplier: u32,
        /// The check.
        sh: SetupHold,
        /// The transition at the end point.
        rf: RiseFall,
        /// The clock edge the cycles count from, or none for the default of the check.
        reference: Option<StartEnd>,
        /// The paths.
        path: PathSpec,
    },
    /// `set_max_delay`.
    SetMaxDelay {
        /// The delay limit.
        value: f64,
        /// The transition at the end point.
        rf: RiseFall,
        /// The paths.
        path: PathSpec,
    },
}

fn unit_finite(u: Option<&Unit>) -> bool {
    u.is_none_or(|u| u.multiplier.is_finite())
}

impl Cmd {
    /// True when every number of the command is finite.
    #[must_use]
    pub fn is_finite(&self) -> bool {
        match self {
            Cmd::CurrentDesign { .. }
            | Cmd::CreateGeneratedClock { .. }
            | Cmd::SetClockGroups { .. }
            | Cmd::SetFalsePath { .. }
            | Cmd::SetMulticyclePath { .. } => true,
            Cmd::SetUnits {
                time,
                capacitance,
                resistance,
                voltage,
                current,
                power,
            } => [time, capacitance, resistance, voltage, current, power]
                .into_iter()
                .all(|u| unit_finite(u.as_ref())),
            Cmd::CreateClock {
                period, waveform, ..
            } => {
                period.is_finite()
                    && waveform
                        .as_ref()
                        .is_none_or(|w| w.iter().all(|x| x.is_finite()))
            }
            Cmd::SetClockLatency { value, .. }
            | Cmd::SetClockUncertainty { value, .. }
            | Cmd::SetIoDelay { value, .. }
            | Cmd::SetLoad { value, .. }
            | Cmd::SetInputTransition { value, .. }
            | Cmd::SetMaxDelay { value, .. } => value.is_finite(),
            Cmd::SetDrivingCell {
                input_transition_rise,
                input_transition_fall,
                ..
            } => [input_transition_rise, input_transition_fall]
                .into_iter()
                .all(|x| x.is_none_or(f64::is_finite)),
        }
    }
}

impl Constraints {
    /// True when every number of every command is finite.
    #[must_use]
    pub fn is_finite(&self) -> bool {
        self.cmds.iter().all(|c| c.cmd.is_finite())
    }

    /// The bytes of the checkpoint section `constraints.bytes`: the postcard encoding.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        postcard::to_stdvec(self)
    }

    /// Decodes [`Constraints::to_bytes`] output. The bytes must hold exactly one value
    /// with finite numbers.
    ///
    /// # Errors
    /// A message saying what is wrong with the bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let (c, rest) = postcard::take_from_bytes::<Self>(bytes)
            .map_err(|e| format!("does not decode: {e}"))?;
        if !rest.is_empty() {
            return Err("has bytes after the constraints".to_owned());
        }
        if !c.is_finite() {
            return Err("has a number that is not finite".to_owned());
        }
        let files = c.files.len();
        for (i, k) in c.cmds.iter().enumerate() {
            if usize::try_from(k.file).map_or(true, |f| f >= files) {
                return Err(format!("command {i} names a file that does not exist"));
            }
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use sc_api::fact::FactSet;

    use super::*;
    use crate::checkpoint::{CheckpointHash, read_owned, write};
    use crate::db::Db;
    use crate::error::DbError;

    fn at(start: u32, end: u32) -> SrcSpan {
        SrcSpan { start, end }
    }

    fn name(text: &str) -> ObjSpec {
        ObjSpec::Name {
            text: text.to_owned(),
            at: at(1, 2),
        }
    }

    fn query(kind: QueryKind, patterns: &[&str]) -> ObjSpec {
        ObjSpec::Query(Query {
            kind,
            patterns: patterns.iter().map(|p| (*p).to_owned()).collect(),
            regexp: true,
            nocase: true,
            hierarchical: true,
            reg_clocks: vec!["clk".to_owned()],
            reg_result: Some(RegisterResult::ClockPins),
            at: at(3, 9),
        })
    }

    fn path() -> PathSpec {
        PathSpec {
            from: vec![query(QueryKind::AllRegisters, &[])],
            to: vec![query(QueryKind::Pins, &["u*/D"])],
            through: vec![vec![name("n1")], vec![query(QueryKind::Nets, &["n2"])]],
        }
    }

    fn unit(m: f64, u: &str) -> Unit {
        Unit {
            multiplier: m,
            unit: u.to_owned(),
        }
    }

    /// One command of every kind, with every field set to a non-default value.
    #[allow(clippy::too_many_lines, reason = "one command of every kind")]
    fn every_cmd() -> Vec<Cmd> {
        vec![
            Cmd::CurrentDesign { name: "top".into() },
            Cmd::SetUnits {
                time: Some(unit(1.0, "ns")),
                capacitance: Some(unit(0.1, "pF")),
                resistance: Some(unit(1.0, "kOhm")),
                voltage: Some(unit(1.0, "V")),
                current: Some(unit(1.0, "mA")),
                power: Some(unit(1.0, "mW")),
            },
            Cmd::CreateClock {
                name: Some("clk".into()),
                period: 10.0,
                waveform: Some(vec![0.0, 5.0]),
                sources: vec![query(QueryKind::Ports, &["clk"])],
                add: true,
            },
            Cmd::CreateGeneratedClock {
                name: Some("div".into()),
                source: vec![name("u/CK")],
                master: Some("clk".into()),
                divide_by: Some(2),
                multiply_by: Some(3),
                edges: Some(vec![1, 3, 5]),
                invert: true,
                add: true,
                targets: vec![name("u/Q")],
            },
            Cmd::SetClockLatency {
                value: 0.25,
                source: true,
                rf: RiseFall::Rise,
                mm: MinMax::Max,
                el: EarlyLate::Late,
                clocks: vec![name("clk")],
                objects: vec![query(QueryKind::Pins, &["u/CK"])],
            },
            Cmd::SetClockUncertainty {
                value: 0.1,
                sh: SetupHold::Hold,
                from: Some(ClockSel {
                    edge: RiseFall::Fall,
                    clocks: vec![name("a")],
                }),
                to: Some(ClockSel {
                    edge: RiseFall::Rise,
                    clocks: vec![query(QueryKind::Clocks, &["b"])],
                }),
                objects: vec![name("p")],
            },
            Cmd::SetClockGroups {
                name: Some("g".into()),
                kind: GroupKind::PhysicallyExclusive,
                groups: vec![vec![name("a")], vec![name("b"), name("c")]],
                allow_paths: true,
            },
            Cmd::SetIoDelay {
                dir: IoDir::Output,
                value: 1.5,
                clock: Some(name("clk")),
                clock_fall: true,
                add_delay: true,
                rf: RiseFall::Fall,
                mm: MinMax::Min,
                ports: vec![query(QueryKind::AllOutputs, &[])],
            },
            Cmd::SetLoad {
                value: 0.02,
                mm: MinMax::Both,
                kind: LoadKind::Wire,
                objects: vec![query(QueryKind::Nets, &["n"])],
            },
            Cmd::SetDrivingCell {
                lib_cell: "BUF_X1".into(),
                library: Some("tt".into()),
                pin: Some("Z".into()),
                from_pin: Some("A".into()),
                rf: RiseFall::Rise,
                mm: MinMax::Max,
                input_transition_rise: Some(0.1),
                input_transition_fall: Some(0.2),
                ports: vec![query(QueryKind::AllInputs, &[])],
            },
            Cmd::SetInputTransition {
                value: 0.3,
                rf: RiseFall::Both,
                mm: MinMax::Min,
                ports: vec![name("in")],
            },
            Cmd::SetFalsePath {
                sh: SetupHold::Setup,
                rf: RiseFall::Fall,
                path: path(),
            },
            Cmd::SetMulticyclePath {
                multiplier: 3,
                sh: SetupHold::Both,
                rf: RiseFall::Rise,
                reference: Some(StartEnd::Start),
                path: path(),
            },
            Cmd::SetMaxDelay {
                value: 7.5,
                rf: RiseFall::Both,
                path: path(),
            },
        ]
    }

    fn cmds(list: Vec<Cmd>) -> Vec<Constraint> {
        list.into_iter()
            .enumerate()
            .map(|(i, cmd)| {
                let i = u32::try_from(i).unwrap();
                Constraint {
                    file: 99,
                    at: at(i * 10, i * 10 + 5),
                    cmd,
                }
            })
            .collect()
    }

    #[test]
    fn constraints_round_trip_checkpoint() {
        let mut db = Db::new();
        let mut t = db.begin();
        assert_eq!(t.add_constraints("a.sdc", cmds(every_cmd())).unwrap(), 0);
        let _ = t.commit("sdc");
        let tmp = tempfile::tempdir().unwrap();
        let hash = CheckpointHash::root(b"constraints");
        let written = write(&db, hash, "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file).unwrap();
        let want = db.snapshot().design;
        let got = loaded.snapshot().design;
        assert_eq!(want.constraints.cmds.len(), 14);
        assert_eq!(got.constraints, want.constraints);
        assert!(want.content_eq(&got));
    }

    /// Two commands whose encoding is pinned.
    fn golden_sample() -> Constraints {
        Constraints {
            files: vec!["a.sdc".to_owned()],
            cmds: vec![
                Constraint {
                    file: 0,
                    at: at(0, 30),
                    cmd: Cmd::CreateClock {
                        name: Some("clk".to_owned()),
                        period: 10.0,
                        waveform: None,
                        sources: vec![name("clk")],
                        add: false,
                    },
                },
                Constraint {
                    file: 0,
                    at: at(31, 60),
                    cmd: Cmd::SetFalsePath {
                        sh: SetupHold::Both,
                        rf: RiseFall::Fall,
                        path: PathSpec {
                            from: vec![],
                            to: vec![name("q")],
                            through: vec![],
                        },
                    },
                },
            ],
        }
    }

    #[test]
    fn constraints_golden_bytes() {
        let hex = golden_sample()
            .to_bytes()
            .unwrap()
            .iter()
            .fold(String::new(), |mut out, b| {
                use std::fmt::Write;
                let _ = write!(out, "{b:02x}");
                out
            });
        assert_eq!(hex, GOLDEN_HEX);
        let back = Constraints::from_bytes(&hex_bytes(GOLDEN_HEX)).unwrap();
        assert_eq!(back, golden_sample());
    }

    fn hex_bytes(h: &str) -> Vec<u8> {
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
            .collect()
    }

    const GOLDEN_HEX: &str = "0105612e7364630200001e020103636c6b000000000000244000010103636c6b010200001f3c0b00020001010171010200";

    #[test]
    fn constraints_append_files() {
        let mut db = Db::new();
        let mut t = db.begin();
        assert_eq!(
            t.add_constraints("a.sdc", cmds(every_cmd()[..2].to_vec()))
                .unwrap(),
            0
        );
        let _ = t.commit("a");
        let mut t = db.begin();
        assert_eq!(
            t.add_constraints("b.sdc", cmds(every_cmd()[2..5].to_vec()))
                .unwrap(),
            1
        );
        let _ = t.commit("b");
        let c = db.snapshot().design.constraints.clone();
        assert_eq!(c.files, ["a.sdc", "b.sdc"]);
        let files: Vec<u32> = c.cmds.iter().map(|k| k.file).collect();
        assert_eq!(files, [0, 0, 1, 1, 1]);
        db.undo().unwrap();
        let c = db.snapshot().design.constraints.clone();
        assert_eq!(c.files, ["a.sdc"]);
        assert_eq!(c.cmds.len(), 2);
        db.redo().unwrap();
        assert_eq!(db.snapshot().design.constraints.files.len(), 2);
    }

    #[test]
    fn constraints_mark_dirty() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.add_constraints("a.sdc", cmds(every_cmd()[..1].to_vec()))
            .unwrap();
        let _ = t.commit("a");
        let g = db.history().last().unwrap();
        assert!(g.dirty().constraints);
        let mut t = db.begin();
        t.add_module("m");
        let _ = t.commit("m");
        assert!(!db.history().last().unwrap().dirty().constraints);
    }

    #[test]
    fn not_finite_rejected() {
        let nan = f64::NAN;
        let inf = f64::INFINITY;
        let bad = vec![
            Cmd::SetUnits {
                time: Some(unit(inf, "ns")),
                capacitance: None,
                resistance: None,
                voltage: None,
                current: None,
                power: None,
            },
            Cmd::CreateClock {
                name: None,
                period: nan,
                waveform: None,
                sources: vec![],
                add: false,
            },
            Cmd::CreateClock {
                name: None,
                period: 1.0,
                waveform: Some(vec![0.0, -inf]),
                sources: vec![],
                add: false,
            },
            Cmd::SetClockLatency {
                value: nan,
                source: false,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                el: EarlyLate::Both,
                clocks: vec![],
                objects: vec![],
            },
            Cmd::SetClockUncertainty {
                value: nan,
                sh: SetupHold::Both,
                from: None,
                to: None,
                objects: vec![],
            },
            Cmd::SetIoDelay {
                dir: IoDir::Input,
                value: inf,
                clock: None,
                clock_fall: false,
                add_delay: false,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ports: vec![],
            },
            Cmd::SetLoad {
                value: nan,
                mm: MinMax::Both,
                kind: LoadKind::Total,
                objects: vec![],
            },
            Cmd::SetDrivingCell {
                lib_cell: "c".into(),
                library: None,
                pin: None,
                from_pin: None,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                input_transition_rise: None,
                input_transition_fall: Some(nan),
                ports: vec![],
            },
            Cmd::SetInputTransition {
                value: nan,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ports: vec![],
            },
            Cmd::SetMaxDelay {
                value: inf,
                rf: RiseFall::Both,
                path: PathSpec {
                    from: vec![],
                    to: vec![],
                    through: vec![],
                },
            },
        ];
        for cmd in bad {
            let mut db = Db::new();
            let mut t = db.begin();
            // A good command first: the call must have no effect at all.
            let good = every_cmd()[..1].to_vec();
            let mut list = cmds(good);
            list.extend(cmds(vec![cmd.clone()]));
            let err = t.add_constraints("a.sdc", list).unwrap_err();
            assert_eq!(err, DbError::NotFinite, "{cmd:?}");
            assert_eq!(sc_api::diag::Diagnostic::from(err).code.as_str(), "DB0014");
            let _ = t.commit("none");
            assert_eq!(db.snapshot().design.constraints.files.len(), 0);
            assert_eq!(db.snapshot().design.constraints.cmds.len(), 0);
        }
    }

    #[test]
    fn from_bytes_checks_everything() {
        let good = golden_sample();
        let bytes = good.to_bytes().unwrap();
        assert_eq!(Constraints::from_bytes(&bytes).unwrap(), good);
        assert!(Constraints::from_bytes(&[]).is_err());
        assert!(Constraints::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(
            Constraints::from_bytes(&extra)
                .unwrap_err()
                .contains("after")
        );
        let mut c = good.clone();
        c.cmds[0].file = 1;
        let e = Constraints::from_bytes(&c.to_bytes().unwrap()).unwrap_err();
        assert!(e.contains("file"), "{e}");
        let mut c = good;
        if let Cmd::CreateClock { period, .. } = &mut c.cmds[0].cmd {
            *period = f64::NAN;
        }
        let e = Constraints::from_bytes(&c.to_bytes().unwrap()).unwrap_err();
        assert!(e.contains("finite"), "{e}");
    }
}
