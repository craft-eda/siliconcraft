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
    /// The mode of each file, one per file in the order of [`Constraints::files`] (the two lists
    /// always have the same length). A file read without a mode is in [`DEFAULT_MODE`].
    pub file_modes: Vec<String>,
    /// The commands of all files, in the order they were added and then in file order.
    pub cmds: Vec<Constraint>,
}

/// The mode of a constraint file that is read without one.
pub const DEFAULT_MODE: &str = "default";

impl Constraints {
    /// The modes that have a file: [`DEFAULT_MODE`] first when a file is in it, then the others
    /// in the order of their first file.
    #[must_use]
    pub fn modes(&self) -> Vec<&str> {
        debug_assert_eq!(self.files.len(), self.file_modes.len());
        let mut out: Vec<&str> = Vec::new();
        for m in &self.file_modes {
            if m != DEFAULT_MODE && !out.contains(&m.as_str()) {
                out.push(m);
            }
        }
        if self.file_modes.iter().any(|m| m == DEFAULT_MODE) {
            out.insert(0, DEFAULT_MODE);
        }
        out
    }

    /// Whether a file is in a mode other than [`DEFAULT_MODE`].
    #[must_use]
    pub fn has_modes(&self) -> bool {
        self.file_modes.iter().any(|m| m != DEFAULT_MODE)
    }

    /// The constraints of one mode: its files and their commands in the order they were added,
    /// with the file indices counted again from 0. Empty when the mode has no file.
    #[must_use]
    pub fn of_mode(&self, mode: &str) -> Constraints {
        debug_assert_eq!(self.files.len(), self.file_modes.len());
        let mut new_index = vec![None; self.files.len()];
        let mut out = Constraints::default();
        for (i, (f, m)) in self.files.iter().zip(&self.file_modes).enumerate() {
            if m == mode {
                new_index[i] = u32::try_from(out.files.len()).ok();
                out.files.push(f.clone());
                out.file_modes.push(m.clone());
            }
        }
        for c in &self.cmds {
            let at = usize::try_from(c.file).ok().and_then(|f| new_index.get(f));
            if let Some(&Some(file)) = at {
                out.cmds.push(Constraint { file, ..c.clone() });
            }
        }
        out
    }

    /// The index in [`Constraints::files`] of file `file` of [`Constraints::of_mode`]`(mode)`.
    /// `None` when the mode has no such file.
    #[must_use]
    pub fn stored_file(&self, mode: &str, file: u32) -> Option<u32> {
        let nth = usize::try_from(file).ok()?;
        let (at, _) = self
            .file_modes
            .iter()
            .enumerate()
            .filter(|(_, m)| *m == mode)
            .nth(nth)?;
        u32::try_from(at).ok()
    }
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
    /// The current design (`current_design` without a name).
    Design,
    /// A library pin, written as `library/cell/pin` (`load_of`).
    LibPin,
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
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per option of the query, as the file writes them"
)]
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
    /// For a register query: only registers on these clocks (`-clock`).
    pub reg_clocks: Vec<String>,
    /// For a register query: only registers triggered by the rising edge of these clocks
    /// (`-rise_clock`).
    pub reg_rise_clocks: Vec<String>,
    /// For a register query: only registers triggered by the falling edge of these clocks
    /// (`-fall_clock`).
    pub reg_fall_clocks: Vec<String>,
    /// For a register query: what to return. `None` is the default of the command.
    pub reg_result: Option<RegisterResult>,
    /// A filter expression (`-filter`), as written.
    pub filter: Option<String>,
    /// Only leaf pins (`-leaf`).
    pub leaf: bool,
    /// Return the segments of the nets (`-segments`).
    pub segments: bool,
    /// The objects the query starts from (`-of_objects`).
    pub of_objects: Vec<ObjSpec>,
    /// Objects given in place of patterns, in a collection that was joined with names.
    pub objects: Vec<ObjSpec>,
    /// Where the query is in the file.
    pub at: SrcSpan,
}

impl Query {
    /// A query of `kind` for `patterns` with no flag and no option, written at `at`.
    #[must_use]
    pub fn plain(kind: QueryKind, patterns: Vec<String>, at: SrcSpan) -> Query {
        Query {
            kind,
            patterns,
            regexp: false,
            nocase: false,
            hierarchical: false,
            reg_clocks: Vec::new(),
            reg_rise_clocks: Vec::new(),
            reg_fall_clocks: Vec::new(),
            reg_result: None,
            filter: None,
            leaf: false,
            segments: false,
            of_objects: Vec::new(),
            objects: Vec::new(),
            at,
        }
    }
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

/// The paths a design rule limit of a clock applies to.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum PathClass {
    /// Clock and data paths.
    Both,
    /// Pins of the clock network (`-clock_path`).
    Clock,
    /// Pins that are not on the clock network (`-data_path`).
    Data,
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
    /// One list per `-through`, `-rise_through` or `-fall_through`, in order.
    pub through: Vec<Vec<ObjSpec>>,
    /// The transition of each list of `through`, in the same order.
    pub through_rf: Vec<RiseFall>,
}

/// What `set_sense` does to the clock or data sense at a pin.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Copy, Clone, PartialEq, Eq)]
pub enum SenseKind {
    /// The clock reaches the sinks with the polarity it has (`-positive`).
    Positive,
    /// The clock reaches the sinks inverted (`-negative`).
    Negative,
    /// The clock stops at the pin (`-stop_propagation`).
    Stop,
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
        /// The master clock: a clock query or a clock name.
        master: Option<ObjSpec>,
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
        /// The delay already includes the source latency of the clock.
        source_latency_included: bool,
        /// The delay already includes the network latency of the clock.
        network_latency_included: bool,
        /// The delay is relative to the arrival of the clock at this pin.
        reference_pin: Option<ObjSpec>,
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
        /// The check: `None` when neither `-setup` nor `-hold` was given.
        sh: Option<SetupHold>,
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
    /// The latency of a clock at the ports of the design, set by `timing.set_io_latency`. It is
    /// not an SDC command. It replaces the network latency of the clock at ports, also of a
    /// propagated clock (whose network latency at ports is otherwise 0).
    SetIoLatency {
        /// The latency.
        value: f64,
        /// The clock.
        clock: ObjSpec,
    },
    /// `set_ideal_network`.
    SetIdealNetwork {
        /// Only the nets of the objects are ideal, the network does not go on through cells.
        no_propagate: bool,
        /// The ports, pins or nets.
        objects: Vec<ObjSpec>,
    },
    /// `set_max_transition`.
    SetMaxTransition {
        /// The limit, in the time unit of the file.
        value: f64,
        /// The transition the limit applies to.
        rf: RiseFall,
        /// The paths the limit applies to.
        path: PathClass,
        /// The designs, clocks, ports or pins.
        objects: Vec<ObjSpec>,
    },
    /// `set_max_capacitance`.
    SetMaxCapacitance {
        /// The limit, in the capacitance unit of the file.
        value: f64,
        /// The paths the limit applies to.
        path: PathClass,
        /// The designs, clocks, ports or pins.
        objects: Vec<ObjSpec>,
    },
    /// `set_max_fanout`.
    SetMaxFanout {
        /// The limit, in fanout load.
        value: f64,
        /// The designs, ports or pins.
        objects: Vec<ObjSpec>,
    },
    /// `set_case_analysis` with the value 0 or 1.
    SetCaseAnalysis {
        /// The constant value.
        value: bool,
        /// The ports or pins.
        objects: Vec<ObjSpec>,
    },
    /// `set_propagated_clock`.
    SetPropagatedClock {
        /// The clocks, ports or pins.
        objects: Vec<ObjSpec>,
    },
    /// `set_sense` (and `set_clock_sense`).
    SetSense {
        /// What the command does at the pins.
        kind: SenseKind,
        /// Which kind of path the setting is for.
        path: PathClass,
        /// Only the clocks of this list are affected. Empty for all clocks.
        clocks: Vec<ObjSpec>,
        /// The setting is at the leaf pins of the clock network (`-clock_leaf`).
        clock_leaf: bool,
        /// The pins.
        pins: Vec<ObjSpec>,
    },
    /// `set_disable_clock_gating_check`.
    SetDisableClockGatingCheck {
        /// The cells or pins.
        objects: Vec<ObjSpec>,
    },
    /// An object that the flow declares missing from the netlist (not an SDC command:
    /// `io.read_sdc` writes it from the declarations of the flow). An unresolved object whose
    /// name matches `pattern` is a note, not an error.
    KnownMissing {
        /// A name pattern (`*` and `?`).
        pattern: String,
        /// Why no such object can exist in the netlist.
        reason: String,
    },
    /// `set_load` with the capacitance of a library pin (`load_of`).
    SetLoadOf {
        /// The library pin, `library/cell/pin`.
        lib_pin: String,
        /// Minimum or maximum.
        mm: MinMax,
        /// What the capacitance is of.
        kind: LoadKind,
        /// The ports or nets.
        objects: Vec<ObjSpec>,
    },
    /// `set_dont_touch`: optimisation and mapping leave the cells and nets alone (`value`), or
    /// no longer do (`false`). Not in SDC 2.2.
    SetDontTouch {
        /// Whether the objects are marked or unmarked.
        value: bool,
        /// The cells and nets.
        objects: Vec<ObjSpec>,
    },
    /// `set_clock_transition`: the slew of an ideal clock at its register clock pins.
    SetClockTransition {
        /// The transition time.
        value: f64,
        /// The transition.
        rf: RiseFall,
        /// Minimum or maximum.
        mm: MinMax,
        /// The clocks.
        clocks: Vec<ObjSpec>,
    },
}

/// A number or a source span found in a command.
#[derive(Copy, Clone, Debug)]
enum Item<'a> {
    Num(f64),
    Span(SrcSpan),
    /// An object query, before its nested objects.
    Query(&'a Query),
    /// A bare name.
    Name(&'a str),
}

fn objs<'a>(list: &'a [ObjSpec], f: &mut dyn FnMut(Item<'a>)) {
    for o in list {
        match o {
            ObjSpec::Query(q) => {
                f(Item::Query(q));
                f(Item::Span(q.at));
                objs(&q.of_objects, f);
                objs(&q.objects, f);
            }
            ObjSpec::Name { at, text } => {
                f(Item::Name(text));
                f(Item::Span(*at));
            }
        }
    }
}

fn path_items<'a>(p: &'a PathSpec, f: &mut dyn FnMut(Item<'a>)) {
    objs(&p.from, f);
    objs(&p.to, f);
    for t in &p.through {
        objs(t, f);
    }
}

fn unit_items<'a>(u: Option<&'a Unit>, f: &mut dyn FnMut(Item<'a>)) {
    if let Some(u) = u {
        f(Item::Num(u.multiplier));
    }
}

fn sel_items<'a>(s: Option<&'a ClockSel>, f: &mut dyn FnMut(Item<'a>)) {
    if let Some(s) = s {
        objs(&s.clocks, f);
    }
}

impl Cmd {
    /// Calls `f` for every object query of the command, the ones nested in `-of_objects` and
    /// in joined collections too, outer before inner.
    pub fn for_each_query<'a>(&'a self, f: &mut dyn FnMut(&'a Query)) {
        self.walk(&mut |item| {
            if let Item::Query(q) = item {
                f(q);
            }
        });
    }

    /// Calls `f` for every bare name of the command, with the same reach as
    /// [`Cmd::for_each_query`].
    pub fn for_each_name<'a>(&'a self, f: &mut dyn FnMut(&'a str)) {
        self.walk(&mut |item| {
            if let Item::Name(n) = item {
                f(n);
            }
        });
    }

    /// Calls `f` for every number and every source span of the command, nested ones
    /// included.
    #[allow(clippy::too_many_lines, reason = "one arm per command")]
    fn walk<'a>(&'a self, f: &mut dyn FnMut(Item<'a>)) {
        match self {
            Cmd::CurrentDesign { .. } | Cmd::KnownMissing { .. } => {}
            Cmd::SetUnits {
                time,
                capacitance,
                resistance,
                voltage,
                current,
                power,
            } => {
                for u in [time, capacitance, resistance, voltage, current, power] {
                    unit_items(u.as_ref(), f);
                }
            }
            Cmd::CreateClock {
                period,
                waveform,
                sources,
                ..
            } => {
                f(Item::Num(*period));
                for x in waveform.iter().flatten() {
                    f(Item::Num(*x));
                }
                objs(sources, f);
            }
            Cmd::CreateGeneratedClock {
                source,
                master,
                targets,
                ..
            } => {
                objs(source, f);
                objs(master.as_slice(), f);
                objs(targets, f);
            }
            Cmd::SetClockLatency {
                value,
                clocks,
                objects,
                ..
            } => {
                f(Item::Num(*value));
                objs(clocks, f);
                objs(objects, f);
            }
            Cmd::SetClockTransition { value, clocks, .. } => {
                f(Item::Num(*value));
                objs(clocks, f);
            }
            Cmd::SetClockUncertainty {
                value,
                from,
                to,
                objects,
                ..
            } => {
                f(Item::Num(*value));
                sel_items(from.as_ref(), f);
                sel_items(to.as_ref(), f);
                objs(objects, f);
            }
            Cmd::SetClockGroups { groups, .. } => {
                for g in groups {
                    objs(g, f);
                }
            }
            Cmd::SetIoDelay {
                value,
                clock,
                reference_pin,
                ports,
                ..
            } => {
                f(Item::Num(*value));
                objs(clock.as_slice(), f);
                objs(reference_pin.as_slice(), f);
                objs(ports, f);
            }
            Cmd::SetIoLatency { value, clock } => {
                f(Item::Num(*value));
                objs(std::slice::from_ref(clock), f);
            }
            Cmd::SetLoad { value, objects, .. }
            | Cmd::SetMaxTransition { value, objects, .. }
            | Cmd::SetMaxCapacitance { value, objects, .. }
            | Cmd::SetMaxFanout { value, objects } => {
                f(Item::Num(*value));
                objs(objects, f);
            }
            Cmd::SetDrivingCell {
                input_transition_rise,
                input_transition_fall,
                ports,
                ..
            } => {
                for x in [input_transition_rise, input_transition_fall]
                    .into_iter()
                    .flatten()
                {
                    f(Item::Num(*x));
                }
                objs(ports, f);
            }
            Cmd::SetIdealNetwork { objects, .. }
            | Cmd::SetCaseAnalysis { objects, .. }
            | Cmd::SetPropagatedClock { objects }
            | Cmd::SetDisableClockGatingCheck { objects }
            | Cmd::SetDontTouch { objects, .. }
            | Cmd::SetLoadOf { objects, .. } => {
                objs(objects, f);
            }
            Cmd::SetSense { clocks, pins, .. } => {
                objs(clocks, f);
                objs(pins, f);
            }
            Cmd::SetInputTransition { value, ports, .. } => {
                f(Item::Num(*value));
                objs(ports, f);
            }
            Cmd::SetFalsePath { path, .. } | Cmd::SetMulticyclePath { path, .. } => {
                path_items(path, f);
            }
            Cmd::SetMaxDelay { value, path, .. } => {
                f(Item::Num(*value));
                path_items(path, f);
            }
        }
    }

    /// Calls `f` for every number of the command.
    fn numbers_mut(&mut self, f: &mut dyn FnMut(&mut f64)) {
        match self {
            Cmd::CurrentDesign { .. }
            | Cmd::CreateGeneratedClock { .. }
            | Cmd::SetClockGroups { .. }
            | Cmd::SetFalsePath { .. }
            | Cmd::SetMulticyclePath { .. }
            | Cmd::SetCaseAnalysis { .. }
            | Cmd::SetPropagatedClock { .. }
            | Cmd::SetSense { .. }
            | Cmd::SetDisableClockGatingCheck { .. }
            | Cmd::SetDontTouch { .. }
            | Cmd::SetLoadOf { .. }
            | Cmd::KnownMissing { .. }
            | Cmd::SetIdealNetwork { .. } => {}
            Cmd::SetUnits {
                time,
                capacitance,
                resistance,
                voltage,
                current,
                power,
            } => {
                for u in [time, capacitance, resistance, voltage, current, power]
                    .into_iter()
                    .flatten()
                {
                    f(&mut u.multiplier);
                }
            }
            Cmd::CreateClock {
                period, waveform, ..
            } => {
                f(period);
                for x in waveform.iter_mut().flatten() {
                    f(x);
                }
            }
            Cmd::SetClockLatency { value, .. }
            | Cmd::SetClockTransition { value, .. }
            | Cmd::SetClockUncertainty { value, .. }
            | Cmd::SetIoDelay { value, .. }
            | Cmd::SetIoLatency { value, .. }
            | Cmd::SetLoad { value, .. }
            | Cmd::SetMaxTransition { value, .. }
            | Cmd::SetMaxCapacitance { value, .. }
            | Cmd::SetMaxFanout { value, .. }
            | Cmd::SetInputTransition { value, .. }
            | Cmd::SetMaxDelay { value, .. } => f(value),
            Cmd::SetDrivingCell {
                input_transition_rise,
                input_transition_fall,
                ..
            } => {
                for x in [input_transition_rise, input_transition_fall]
                    .into_iter()
                    .flatten()
                {
                    f(x);
                }
            }
        }
    }

    /// The first rule the command breaks, if any: a number that is not finite, or a
    /// source span that ends before it starts. `at` is the span of the command itself.
    pub(crate) fn broken_rule(&self, at: SrcSpan) -> Option<Break> {
        let mut found = (at.start > at.end).then_some(Break::Span);
        self.walk(&mut |item| {
            let hit = match item {
                Item::Num(x) => (!x.is_finite()).then_some(Break::NotFinite),
                Item::Span(s) => (s.start > s.end).then_some(Break::Span),
                Item::Query(_) | Item::Name(_) => None,
            };
            found = found.or(hit);
        });
        found.or(match self {
            Cmd::SetFalsePath { path, .. }
            | Cmd::SetMulticyclePath { path, .. }
            | Cmd::SetMaxDelay { path, .. }
                if path.through.len() != path.through_rf.len() =>
            {
                Some(Break::ThroughEdges {
                    through: path.through.len(),
                    edges: path.through_rf.len(),
                })
            }
            _ => None,
        })
    }

    /// True when a number of the command is negative zero.
    fn has_negative_zero(&self) -> bool {
        let mut found = false;
        self.walk(&mut |item| {
            if let Item::Num(x) = item {
                found |= x == 0.0 && x.is_sign_negative();
            }
        });
        found
    }

    /// Turns every negative zero of the command into positive zero.
    pub(crate) fn normalise_zero(&mut self) {
        self.numbers_mut(&mut |x| *x += 0.0);
    }
}

/// Which rule a command broke.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Break {
    NotFinite,
    Span,
    /// The numbers of `-through` lists and of their edges.
    ThroughEdges {
        through: usize,
        edges: usize,
    },
}

/// The first byte of `constraints.bytes`: the layout of the bytes that follow. The modes of the
/// files are not in these bytes: see [`Constraints::modes_bytes`].
pub const FORMAT: u8 = 2;

#[derive(Serialize)]
struct WireOut<'a> {
    files: &'a [String],
    cmds: &'a [Constraint],
}

#[derive(Deserialize)]
struct WireIn {
    files: Vec<String>,
    cmds: Vec<Constraint>,
}

impl Constraints {
    /// The bytes of the checkpoint section `constraints.bytes`: the format byte
    /// ([`FORMAT`]) and the postcard encoding of the files and commands. The modes of the
    /// files are not part of it.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        debug_assert_eq!(self.files.len(), self.file_modes.len());
        let mut out = vec![FORMAT];
        out.extend(postcard::to_stdvec(&WireOut {
            files: &self.files,
            cmds: &self.cmds,
        })?);
        Ok(out)
    }

    /// The bytes of the optional checkpoint section `constraints.modes`: the postcard encoding
    /// of the mode of each file. `None` when every file is in [`DEFAULT_MODE`], so the
    /// checkpoint of a design with one mode has no such section.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn modes_bytes(&self) -> Result<Option<Vec<u8>>, postcard::Error> {
        debug_assert_eq!(self.files.len(), self.file_modes.len());
        if !self.has_modes() {
            return Ok(None);
        }
        postcard::to_stdvec(&self.file_modes).map(Some)
    }

    /// Sets the modes of the files from the bytes of [`Constraints::modes_bytes`]. The bytes
    /// must be the canonical encoding of one mode per file, no name empty, and at least one
    /// mode other than [`DEFAULT_MODE`] (else the section is not written).
    ///
    /// Memory use is bounded by the input: a count read from the bytes does not size an
    /// allocation.
    ///
    /// # Errors
    /// A message saying what is wrong with the bytes.
    pub fn set_modes_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        let (modes, _) = postcard::take_from_bytes::<Vec<String>>(bytes)
            .map_err(|e| format!("does not decode: {e}"))?;
        if modes.len() != self.files.len() {
            return Err(format!(
                "has {} modes for {} constraint files",
                modes.len(),
                self.files.len()
            ));
        }
        if modes.iter().any(String::is_empty) {
            return Err("has an empty mode name".to_owned());
        }
        if modes.iter().all(|m| m == DEFAULT_MODE) {
            return Err("has only the mode default, so it must not be written".to_owned());
        }
        let again = postcard::to_stdvec(&modes).map_err(|e| format!("does not encode: {e}"))?;
        if again != bytes {
            return Err("is not in canonical form".to_owned());
        }
        self.file_modes = modes;
        Ok(())
    }

    /// Decodes [`Constraints::to_bytes`] output; every file is in [`DEFAULT_MODE`]. The bytes
    /// must be the canonical encoding of one value: the format byte, then postcard bytes that
    /// encode the decoded value again to the same bytes. Numbers must be finite and not
    /// negative zero, spans must not end before they start, and file indices must name a
    /// listed file.
    ///
    /// Memory use is bounded by the input: a count read from the bytes does not size an
    /// allocation. Decoded values can take about 40 times the input when it holds many
    /// empty lists: a [`Constraint`] is 208 bytes in memory (`size_of`) and a command with
    /// empty lists takes about 5 bytes encoded.
    ///
    /// # Errors
    /// A message saying what is wrong with the bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let Some((&format, body)) = bytes.split_first() else {
            return Err("does not decode: it is empty".to_owned());
        };
        if format != FORMAT {
            return Err(format!("has an unknown constraints format {format}"));
        }
        let (w, _) = postcard::take_from_bytes::<WireIn>(body)
            .map_err(|e| format!("does not decode: {e}"))?;
        let file_modes = vec![DEFAULT_MODE.to_owned(); w.files.len()];
        let c = Constraints {
            files: w.files,
            file_modes,
            cmds: w.cmds,
        };
        let again = c.to_bytes().map_err(|e| format!("does not encode: {e}"))?;
        if again != bytes {
            return Err("is not in canonical form".to_owned());
        }
        let files = c.files.len();
        for (i, k) in c.cmds.iter().enumerate() {
            if usize::try_from(k.file).map_or(true, |f| f >= files) {
                return Err(format!("command {i} names a file that does not exist"));
            }
            if k.cmd.has_negative_zero() {
                return Err(format!("command {i} has a negative zero"));
            }
            match k.cmd.broken_rule(k.at) {
                Some(Break::NotFinite) => {
                    return Err(format!("command {i} has a number that is not finite"));
                }
                Some(Break::Span) => {
                    return Err(format!("command {i} has a span that ends before it starts"));
                }
                Some(Break::ThroughEdges { through, edges }) => {
                    return Err(format!(
                        "command {i} has {through} `-through` lists and {edges} `-through` edges"
                    ));
                }
                None => {}
            }
        }
        Ok(c)
    }
}

/// A rule a constraint command can break. The message names the rule.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum ConstraintRule {
    /// A number is NaN or infinite.
    #[error("a number in {file} at bytes {} to {} is not finite", .at.start, .at.end)]
    NotFinite {
        /// The constraint file.
        file: String,
        /// The command.
        at: SrcSpan,
    },
    /// A source span ends before it starts.
    #[error("a span in {file} at bytes {} to {} ends before it starts", .at.start, .at.end)]
    BadSpan {
        /// The constraint file.
        file: String,
        /// The command.
        at: SrcSpan,
    },
    /// An exception has a different number of `-through` lists and `-through` edges.
    #[error(
        "an exception in {file} at bytes {} to {} has {through} `-through` lists and {edges} \
         `-through` edges",
        .at.start, .at.end
    )]
    ThroughEdges {
        /// The constraint file.
        file: String,
        /// The command.
        at: SrcSpan,
        /// The number of lists.
        through: usize,
        /// The number of edges.
        edges: usize,
    },
    /// A file was given an empty mode name.
    #[error("the constraint file {file} has an empty mode name")]
    EmptyMode {
        /// The constraint file.
        file: String,
    },
    /// The files or the commands outnumber what a 32-bit index can count.
    #[error("there are more constraint files or commands than a 32-bit index can count")]
    TooMany,
}

impl Break {
    pub(crate) fn rule(self, file: String, at: SrcSpan) -> ConstraintRule {
        match self {
            Break::NotFinite => ConstraintRule::NotFinite { file, at },
            Break::Span => ConstraintRule::BadSpan { file, at },
            Break::ThroughEdges { through, edges } => ConstraintRule::ThroughEdges {
                file,
                at,
                through,
                edges,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use craft_api::fact::FactSet;

    use super::*;
    use crate::checkpoint::{CheckpointHash, read_owned, write};
    use crate::db::Db;
    use crate::error::DbError;
    use craft_api::diag::{Diagnostic, Location};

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
            reg_rise_clocks: vec!["rclk".to_owned()],
            reg_fall_clocks: vec!["fclk".to_owned()],
            reg_result: Some(RegisterResult::ClockPins),
            filter: Some("@pin_direction == in".to_owned()),
            leaf: true,
            segments: true,
            of_objects: vec![name("of1")],
            objects: vec![name("o2")],
            at: at(3, 9),
        })
    }

    fn path() -> PathSpec {
        PathSpec {
            from: vec![query(QueryKind::AllRegisters, &[])],
            to: vec![query(QueryKind::Pins, &["u*/D"])],
            through: vec![vec![name("n1")], vec![query(QueryKind::Nets, &["n2"])]],
            through_rf: vec![RiseFall::Both, RiseFall::Fall],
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
                master: Some(name("clk")),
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
                source_latency_included: true,
                network_latency_included: false,
                reference_pin: Some(query(QueryKind::Pins, &["u/CK"])),
                rf: RiseFall::Fall,
                mm: MinMax::Min,
                ports: vec![query(QueryKind::AllOutputs, &[])],
            },
            Cmd::SetIoLatency {
                value: 0.4,
                clock: name("clk"),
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
            Cmd::SetIdealNetwork {
                no_propagate: true,
                objects: vec![name("rst_n")],
            },
            Cmd::SetMaxTransition {
                value: 0.4,
                rf: RiseFall::Fall,
                path: PathClass::Clock,
                objects: vec![query(QueryKind::Clocks, &["clk"])],
            },
            Cmd::SetMaxCapacitance {
                value: 0.2,
                path: PathClass::Data,
                objects: vec![query(QueryKind::Design, &[])],
            },
            Cmd::SetMaxFanout {
                value: 16.0,
                objects: vec![name("u/Z")],
            },
            Cmd::SetFalsePath {
                sh: SetupHold::Setup,
                rf: RiseFall::Fall,
                path: path(),
            },
            Cmd::SetMulticyclePath {
                multiplier: 3,
                sh: Some(SetupHold::Both),
                rf: RiseFall::Rise,
                reference: Some(StartEnd::Start),
                path: path(),
            },
            Cmd::SetMaxDelay {
                value: 7.5,
                rf: RiseFall::Both,
                path: path(),
            },
            Cmd::SetCaseAnalysis {
                value: true,
                objects: vec![name("test_mode")],
            },
            Cmd::SetPropagatedClock {
                objects: vec![query(QueryKind::Clocks, &["clk"])],
            },
            Cmd::SetDontTouch {
                value: false,
                objects: vec![query(QueryKind::Nets, &["n*"])],
            },
            Cmd::SetClockTransition {
                value: 0.2,
                rf: RiseFall::Fall,
                mm: MinMax::Max,
                clocks: vec![name("clk")],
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
        assert_eq!(
            t.add_constraints("a.sdc", "default", cmds(every_cmd()))
                .unwrap(),
            0
        );
        let _ = t.commit("sdc");
        let tmp = tempfile::tempdir().unwrap();
        let hash = CheckpointHash::root(b"constraints");
        let written = write(&db, hash, "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &crate::ext::SectionRegistry::core()).unwrap();
        let want = db.snapshot().design;
        let got = loaded.snapshot().design;
        assert_eq!(want.constraints.cmds.len(), 23);
        assert_eq!(got.constraints, want.constraints);
        assert!(want.content_eq(&got));
    }

    /// Two commands whose encoding is pinned.
    fn golden_sample() -> Constraints {
        Constraints {
            files: vec!["a.sdc".to_owned()],
            file_modes: vec!["default".to_owned()],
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
                            through_rf: vec![],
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

    const GOLDEN_HEX: &str = "020105612e7364630200001e020103636c6b000000000000244000010103636c6b010200001f3c0b0002000101017101020000";

    #[test]
    fn constraints_append_files() {
        let mut db = Db::new();
        let mut t = db.begin();
        assert_eq!(
            t.add_constraints("a.sdc", "default", cmds(every_cmd()[..2].to_vec()))
                .unwrap(),
            0
        );
        let _ = t.commit("a");
        let mut t = db.begin();
        assert_eq!(
            t.add_constraints("b.sdc", "default", cmds(every_cmd()[2..5].to_vec()))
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
        t.add_constraints("a.sdc", "default", cmds(every_cmd()[..1].to_vec()))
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
    #[allow(clippy::too_many_lines, reason = "one command per number")]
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
            Cmd::SetClockTransition {
                value: nan,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                clocks: vec![],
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
                source_latency_included: false,
                network_latency_included: false,
                reference_pin: None,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ports: vec![],
            },
            Cmd::SetIoLatency {
                value: inf,
                clock: name("c"),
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
            Cmd::SetMaxTransition {
                value: nan,
                rf: RiseFall::Both,
                path: PathClass::Both,
                objects: vec![],
            },
            Cmd::SetMaxCapacitance {
                value: inf,
                path: PathClass::Both,
                objects: vec![],
            },
            Cmd::SetMaxFanout {
                value: nan,
                objects: vec![],
            },
            Cmd::SetMaxDelay {
                value: inf,
                rf: RiseFall::Both,
                path: PathSpec {
                    from: vec![],
                    to: vec![],
                    through: vec![],
                    through_rf: vec![],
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
            let err = t.add_constraints("a.sdc", "default", list).unwrap_err();
            let rule = ConstraintRule::NotFinite {
                file: "a.sdc".to_owned(),
                at: at(0, 5),
            };
            assert_eq!(err, DbError::BadConstraint(rule), "{cmd:?}");
            let diag = Diagnostic::from(err);
            assert_eq!(diag.code().as_str(), "DB0014");
            assert_eq!(
                diag.locations,
                vec![Location::Span {
                    file: "a.sdc".to_owned(),
                    start: 0,
                    end: 5
                }]
            );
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
                .contains("canonical form")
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

    /// The `every_cmd` sample under one file.
    fn every_sample() -> Constraints {
        Constraints {
            files: vec!["a.sdc".to_owned()],
            file_modes: vec!["default".to_owned()],
            cmds: every_cmd()
                .into_iter()
                .map(|cmd| Constraint {
                    file: 0,
                    at: at(0, 1),
                    cmd,
                })
                .collect(),
        }
    }

    #[test]
    fn every_variant_golden_bytes() {
        let bytes = every_sample().to_bytes().unwrap();
        let hex = bytes.iter().fold(String::new(), |mut out, b| {
            use std::fmt::Write;
            let _ = write!(out, "{b:02x}");
            out
        });
        assert_eq!(hex, EVERY_HEX);
        assert_eq!(Constraints::from_bytes(&bytes).unwrap(), every_sample());
    }

    const EVERY_HEX: &str = "020105612e736463170000010003746f700000010101000000000000f03f026e73019a9999999999b93f02704601000000000000f03f046b4f686d01000000000000f03f015601000000000000f03f026d4101000000000000f03f026d57000001020103636c6b00000000000024400102000000000000000000000000000014400100000103636c6b0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f320102030901000001030103646976010104752f434b0102010103636c6b01020102010301030103050101010103752f51010200000104000000000000d03f01010202010103636c6b01020100010104752f434b0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309000001059a9999999999b93f02010201010161010201010100040101620101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090101017001020000010601016702020101016101020201016201020101630102010000010701000000000000f83f010103636c6b0102010101000100010104752f434b0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090201010006000101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090000010e9a9999999999d93f0103636c6b0102000001087b14ae47e17a943f000201000301016e0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f320102030900000109064255465f58310102747401015a0101410102019a9999999999b93f019a9999999999c93f010005000101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090000010a333333333333d33f0001010102696e01020000010f010101057273745f6e0102000001109a9999999999d93f02010100040103636c6b0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309000001119a9999999999c93f02010008000101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309000001120000000000003040010103752f5a01020000010b0102010007000101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090100010104752a2f440101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309020101026e31010201000301026e320101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090200020000010c030100010100010007000101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090100010104752a2f440101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309020101026e31010201000301026e320101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090200020000010d0000000000001e4000010007000101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090100010104752a2f440101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309020101026e31010201000301026e320101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090200020000011301010109746573745f6d6f64650102000001140100040103636c6b0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309000001190001000301026e2a0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090000011a9a9999999999c93f0202010103636c6b0102";

    #[test]
    fn non_canonical_bytes_rejected() {
        // The file count 1 written as the two-byte varint 81 00.
        let mut bytes = golden_sample().to_bytes().unwrap();
        assert_eq!(bytes[1], 1);
        bytes.splice(1..2, [0x81, 0x00]);
        let e = Constraints::from_bytes(&bytes).unwrap_err();
        assert!(e.contains("canonical form"), "{e}");
    }

    #[test]
    fn unknown_format_rejected() {
        let mut bytes = golden_sample().to_bytes().unwrap();
        // The layout before the clock edge filters of a register query is not read.
        for format in [1, 4] {
            bytes[0] = format;
            let e = Constraints::from_bytes(&bytes).unwrap_err();
            assert!(e.contains("unknown constraints format"), "{e}");
        }
    }

    fn load_cmd(value: f64) -> Constraint {
        Constraint {
            file: 0,
            at: at(0, 4),
            cmd: Cmd::SetLoad {
                value,
                mm: MinMax::Both,
                kind: LoadKind::Total,
                objects: vec![],
            },
        }
    }

    #[test]
    fn negative_zero_normalised_and_rejected() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.add_constraints("a.sdc", "default", vec![load_cmd(-0.0)])
            .unwrap();
        let _ = t.commit("z");
        let c = db.snapshot().design.constraints.clone();
        let Cmd::SetLoad { value, .. } = &c.cmds[0].cmd else {
            panic!("{c:?}");
        };
        assert!(value.is_sign_positive() && *value == 0.0);
        let mut bad = (*c).clone();
        if let Cmd::SetLoad { value, .. } = &mut bad.cmds[0].cmd {
            *value = -0.0;
        }
        let e = Constraints::from_bytes(&bad.to_bytes().unwrap()).unwrap_err();
        assert!(e.contains("negative zero"), "{e}");
    }

    #[test]
    fn spans_must_not_end_before_they_start() {
        let backwards = at(5, 4);
        let nested = Constraint {
            file: 0,
            at: at(0, 9),
            cmd: Cmd::SetInputTransition {
                value: 1.0,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ports: vec![ObjSpec::Name {
                    text: "p".into(),
                    at: backwards,
                }],
            },
        };
        let mut outer = load_cmd(1.0);
        outer.at = backwards;
        for (c, name) in [(nested, "nested"), (outer, "outer")] {
            let mut db = Db::new();
            let mut t = db.begin();
            let e = t
                .add_constraints("a.sdc", "default", vec![c.clone()])
                .unwrap_err();
            let DbError::BadConstraint(ConstraintRule::BadSpan { .. }) = &e else {
                panic!("{name}: {e:?}");
            };
            assert_eq!(Diagnostic::from(e).code().as_str(), "DB0014");
            let set = Constraints {
                files: vec!["a.sdc".into()],
                file_modes: vec!["default".to_owned()],
                cmds: vec![c],
            };
            let e = Constraints::from_bytes(&set.to_bytes().unwrap()).unwrap_err();
            assert!(e.contains("ends before it starts"), "{name}: {e}");
        }
    }

    #[test]
    fn through_lists_and_through_edges_must_be_as_many() {
        let path = |through: usize, edges: usize| PathSpec {
            from: vec![],
            to: vec![],
            through: vec![vec![name("a")]; through],
            through_rf: vec![RiseFall::Both; edges],
        };
        let cmd = |path: PathSpec| Constraint {
            file: 0,
            at: at(0, 5),
            cmd: Cmd::SetFalsePath {
                sh: SetupHold::Both,
                rf: RiseFall::Both,
                path,
            },
        };
        // Equal numbers pass; a list without an edge and an edge without a list do not.
        let mut db = Db::new();
        let mut t = db.begin();
        t.add_constraints("a.sdc", "default", vec![cmd(path(2, 2))])
            .unwrap();
        for (through, edges) in [(2, 1), (1, 2), (1, 0)] {
            let c = cmd(path(through, edges));
            let e = t
                .add_constraints("a.sdc", "default", vec![c.clone()])
                .unwrap_err();
            assert_eq!(
                e,
                DbError::BadConstraint(ConstraintRule::ThroughEdges {
                    file: "a.sdc".to_owned(),
                    at: at(0, 5),
                    through,
                    edges,
                })
            );
            let diag = Diagnostic::from(e);
            assert_eq!(diag.code().as_str(), "DB0042");
            assert!(
                diag.message.contains(&format!(
                    "{through} `-through` lists and {edges} `-through` edges"
                )),
                "{}",
                diag.message
            );
            let set = Constraints {
                files: vec!["a.sdc".into()],
                file_modes: vec!["default".to_owned()],
                cmds: vec![c],
            };
            let e = Constraints::from_bytes(&set.to_bytes().unwrap()).unwrap_err();
            assert!(
                e.contains(&format!(
                    "{through} `-through` lists and {edges} `-through` edges"
                )),
                "{e}"
            );
        }
    }

    /// Lists every value of an enum once. The match fails to compile when the enum gains
    /// a variant that is not listed, so the variety golden cannot miss one.
    macro_rules! all_of {
        ($name:ident, $t:ident, $($v:ident),+) => {
            fn $name() -> Vec<$t> {
                #[allow(dead_code, reason = "only the exhaustive match matters")]
                fn exhaustive(e: $t) {
                    match e {
                        $($t::$v => {}),+
                    }
                }
                vec![$($t::$v),+]
            }
        };
    }

    all_of!(
        query_kinds,
        QueryKind,
        Ports,
        Pins,
        Cells,
        Nets,
        Clocks,
        AllInputs,
        AllOutputs,
        AllRegisters,
        Design,
        LibPin
    );
    all_of!(sense_kinds, SenseKind, Positive, Negative, Stop);
    all_of!(
        register_results,
        RegisterResult,
        Cells,
        DataPins,
        ClockPins,
        OutputPins
    );
    all_of!(min_maxes, MinMax, Both, Min, Max);
    all_of!(rise_falls, RiseFall, Both, Rise, Fall);
    all_of!(setup_holds, SetupHold, Both, Setup, Hold);
    all_of!(early_lates, EarlyLate, Both, Early, Late);
    all_of!(start_ends, StartEnd, Start, End);
    all_of!(io_dirs, IoDir, Input, Output);
    all_of!(load_kinds, LoadKind, Total, Pin, Wire);
    all_of!(
        group_kinds,
        GroupKind,
        Asynchronous,
        LogicallyExclusive,
        PhysicallyExclusive
    );

    fn no_path() -> PathSpec {
        PathSpec {
            from: vec![],
            to: vec![],
            through: vec![],
            through_rf: vec![],
        }
    }

    /// Commands that carry every enum value at least once and the empty side of every
    /// optional field.
    #[allow(clippy::too_many_lines, reason = "one command per option field")]
    fn variety_cmds() -> Vec<Cmd> {
        let mut out = Vec::new();
        // Every query kind and register result, and a register query with no result.
        let mut queries: Vec<ObjSpec> = Vec::new();
        for k in query_kinds() {
            for r in register_results().into_iter().map(Some).chain([None]) {
                queries.push(ObjSpec::Query(Query {
                    kind: k,
                    patterns: vec![],
                    regexp: false,
                    nocase: false,
                    hierarchical: false,
                    reg_clocks: vec![],
                    reg_rise_clocks: vec![],
                    reg_fall_clocks: vec![],
                    reg_result: r,
                    filter: None,
                    leaf: false,
                    segments: false,
                    of_objects: vec![],
                    objects: vec![],
                    at: at(0, 0),
                }));
            }
        }
        out.push(Cmd::SetFalsePath {
            sh: SetupHold::Both,
            rf: RiseFall::Both,
            path: PathSpec {
                from: queries,
                to: vec![],
                through: vec![vec![], vec![], vec![]],
                through_rf: rise_falls(),
            },
        });
        for (i, el) in early_lates().into_iter().enumerate() {
            let rf = rise_falls()[i % 3];
            let mm = min_maxes()[i % 3];
            out.push(Cmd::SetClockLatency {
                value: 0.0,
                source: false,
                rf,
                mm,
                el,
                clocks: vec![],
                objects: vec![],
            });
        }
        for sh in setup_holds() {
            for rf in rise_falls() {
                out.push(Cmd::SetClockUncertainty {
                    value: 0.0,
                    sh,
                    from: None,
                    to: None,
                    objects: vec![],
                });
                out.push(Cmd::SetMaxDelay {
                    value: 0.0,
                    rf,
                    path: no_path(),
                });
            }
        }
        for reference in start_ends().into_iter().map(Some).chain([None]) {
            out.push(Cmd::SetMulticyclePath {
                multiplier: 0,
                sh: None,
                rf: RiseFall::Both,
                reference,
                path: no_path(),
            });
        }
        for sh in setup_holds() {
            out.push(Cmd::SetMulticyclePath {
                multiplier: 1,
                sh: Some(sh),
                rf: RiseFall::Rise,
                reference: None,
                path: no_path(),
            });
        }
        for dir in io_dirs() {
            for mm in min_maxes() {
                out.push(Cmd::SetIoDelay {
                    dir,
                    value: 0.0,
                    clock: None,
                    clock_fall: false,
                    add_delay: false,
                    source_latency_included: false,
                    network_latency_included: false,
                    reference_pin: None,
                    rf: RiseFall::Both,
                    mm,
                    ports: vec![],
                });
            }
        }
        out.push(Cmd::SetIoLatency {
            value: 0.0,
            clock: query(QueryKind::Clocks, &[]),
        });
        for kind in load_kinds() {
            out.push(Cmd::SetLoad {
                value: 0.0,
                mm: MinMax::Both,
                kind,
                objects: vec![],
            });
        }
        for kind in group_kinds() {
            out.push(Cmd::SetClockGroups {
                name: None,
                kind,
                groups: vec![],
                allow_paths: false,
            });
        }
        // The empty side of every optional field.
        out.push(Cmd::SetUnits {
            time: None,
            capacitance: None,
            resistance: None,
            voltage: None,
            current: None,
            power: None,
        });
        out.push(Cmd::CreateClock {
            name: None,
            period: 1.0,
            waveform: None,
            sources: vec![],
            add: false,
        });
        out.push(Cmd::CreateGeneratedClock {
            name: None,
            source: vec![],
            master: None,
            divide_by: None,
            multiply_by: None,
            edges: None,
            invert: false,
            add: false,
            targets: vec![],
        });
        out.push(Cmd::SetDrivingCell {
            lib_cell: "c".into(),
            library: None,
            pin: None,
            from_pin: None,
            rf: RiseFall::Both,
            mm: MinMax::Both,
            input_transition_rise: None,
            input_transition_fall: None,
            ports: vec![],
        });
        out.push(Cmd::SetInputTransition {
            value: 0.0,
            rf: RiseFall::Fall,
            mm: MinMax::Max,
            ports: vec![],
        });
        for no_propagate in [false, true] {
            out.push(Cmd::SetIdealNetwork {
                no_propagate,
                objects: vec![],
            });
        }
        for path in [PathClass::Both, PathClass::Clock, PathClass::Data] {
            for rf in [RiseFall::Both, RiseFall::Rise, RiseFall::Fall] {
                out.push(Cmd::SetMaxTransition {
                    value: 0.0,
                    rf,
                    path,
                    objects: vec![],
                });
            }
            out.push(Cmd::SetMaxCapacitance {
                value: 0.0,
                path,
                objects: vec![],
            });
        }
        out.push(Cmd::SetMaxFanout {
            value: 0.0,
            objects: vec![],
        });
        out.push(Cmd::KnownMissing {
            pattern: "u_pad/*/SR".to_owned(),
            reason: "pin inside the pad macro".to_owned(),
        });
        for (i, kind) in sense_kinds().into_iter().enumerate() {
            out.push(Cmd::SetSense {
                kind,
                path: [PathClass::Both, PathClass::Clock, PathClass::Data][i % 3],
                clocks: if i % 2 == 0 {
                    vec![]
                } else {
                    vec![name("clk")]
                },
                clock_leaf: i % 2 == 1,
                pins: vec![query(QueryKind::Pins, &["u/Q"])],
            });
        }
        out.push(Cmd::SetDisableClockGatingCheck {
            objects: vec![query(QueryKind::Cells, &["u*"])],
        });
        out.push(Cmd::SetDontTouch {
            value: true,
            objects: vec![
                query(QueryKind::Cells, &["u*"]),
                query(QueryKind::Nets, &["n*"]),
            ],
        });
        out.push(Cmd::SetClockTransition {
            value: 0.0,
            rf: RiseFall::Rise,
            mm: MinMax::Min,
            clocks: vec![],
        });
        for (i, kind) in [LoadKind::Total, LoadKind::Pin, LoadKind::Wire]
            .into_iter()
            .enumerate()
        {
            out.push(Cmd::SetLoadOf {
                lib_pin: "lib/cell/Y".to_owned(),
                mm: min_maxes()[i],
                kind,
                objects: vec![],
            });
        }
        out
    }

    #[test]
    fn variety_golden_bytes() {
        let set = Constraints {
            files: vec!["a.sdc".to_owned()],
            file_modes: vec!["default".to_owned()],
            cmds: variety_cmds()
                .into_iter()
                .map(|cmd| Constraint {
                    file: 0,
                    at: at(0, 1),
                    cmd,
                })
                .collect(),
        };
        let bytes = set.to_bytes().unwrap();
        let hex = bytes.iter().fold(String::new(), |mut out, b| {
            use std::fmt::Write;
            let _ = write!(out, "{b:02x}");
            out
        });
        assert_eq!(hex, VARIETY_HEX);
        assert_eq!(Constraints::from_bytes(&bytes).unwrap(), set);
    }

    /// Three files: `a.sdc` in `func`, `b.sdc` in `scan`, `c.sdc` in `func`.
    fn two_modes_db() -> Db {
        let mut db = Db::new();
        for (file, mode, from, to) in [
            ("a.sdc", "func", 0, 2),
            ("b.sdc", "scan", 2, 3),
            ("c.sdc", "func", 3, 5),
        ] {
            let mut t = db.begin();
            t.add_constraints(file, mode, cmds(every_cmd()[from..to].to_vec()))
                .unwrap();
            let _ = t.commit(file);
        }
        db
    }

    #[test]
    fn add_constraints_without_modes_is_default() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.add_constraints("a.sdc", DEFAULT_MODE, cmds(every_cmd()[..2].to_vec()))
            .unwrap();
        let _ = t.commit("a");
        let c = db.snapshot().design.constraints.clone();
        assert_eq!(c.file_modes, ["default"]);
        assert_eq!(c.modes(), ["default"]);
        assert!(!c.has_modes());
        assert_eq!(c.of_mode("default"), *c);
    }

    #[test]
    fn two_modes_keep_their_files() {
        let mut db = two_modes_db();
        let c = db.snapshot().design.constraints.clone();
        assert_eq!(c.files, ["a.sdc", "b.sdc", "c.sdc"]);
        assert_eq!(c.file_modes, ["func", "scan", "func"]);
        assert_eq!(c.modes(), ["func", "scan"]);
        let func = c.of_mode("func");
        assert_eq!(func.files, ["a.sdc", "c.sdc"]);
        assert_eq!(func.file_modes, ["func", "func"]);
        assert_eq!(func.cmds.len(), 4);
        // File indices count again from 0 inside the view, commands keep their order.
        let files: Vec<u32> = func.cmds.iter().map(|k| k.file).collect();
        assert_eq!(files, [0, 0, 1, 1]);
        assert_eq!(func.cmds[2].cmd, c.cmds[3].cmd);
        let scan = c.of_mode("scan");
        assert_eq!(scan.files, ["b.sdc"]);
        assert_eq!(scan.cmds.len(), 1);
        assert_eq!(scan.cmds[0].file, 0);
        assert_eq!(scan.cmds[0].cmd, c.cmds[2].cmd);
        assert_eq!(c.of_mode("other"), Constraints::default());
        // The way back from an index inside the view to the stored one.
        let stored: Vec<_> = (0..3).map(|f| c.stored_file("func", f)).collect();
        assert_eq!(stored, [Some(0), Some(2), None]);
        assert_eq!(c.stored_file("scan", 0), Some(1));
        assert_eq!(c.stored_file("other", 0), None);
        // Undo removes the file and its mode together.
        db.undo().unwrap();
        let c = db.snapshot().design.constraints.clone();
        assert_eq!(c.files.len(), c.file_modes.len());
        assert_eq!(c.modes(), ["func", "scan"]);
        db.undo().unwrap();
        assert_eq!(db.snapshot().design.constraints.modes(), ["func"]);
    }

    #[test]
    fn default_mode_comes_first_in_modes() {
        let mut db = Db::new();
        for (file, mode) in [("a.sdc", "func"), ("b.sdc", "default"), ("c.sdc", "scan")] {
            let mut t = db.begin();
            t.add_constraints(file, mode, cmds(every_cmd()[..1].to_vec()))
                .unwrap();
            let _ = t.commit(file);
        }
        let c = db.snapshot().design.constraints.clone();
        assert_eq!(c.modes(), ["default", "func", "scan"]);
        assert!(c.has_modes());
    }

    #[test]
    fn empty_mode_name_is_an_error() {
        let mut db = Db::new();
        let mut t = db.begin();
        let e = t
            .add_constraints("a.sdc", "", cmds(every_cmd()[..1].to_vec()))
            .unwrap_err();
        let d = Diagnostic::from(e);
        assert_eq!(d.code().as_str(), "DB0213");
        assert!(d.message.contains("a.sdc"), "{}", d.message);
        drop(t);
        assert_eq!(db.snapshot().design.constraints.files.len(), 0);
    }

    #[test]
    fn modes_are_not_in_the_constraint_bytes() {
        let c = two_modes_db().snapshot().design.constraints.clone();
        let bytes = c.to_bytes().unwrap();
        assert_eq!(bytes[0], FORMAT);
        // The same files and commands with every file in `default` encode to the same bytes.
        let mut plain = (*c).clone();
        plain.file_modes = vec![DEFAULT_MODE.to_owned(); 3];
        assert_eq!(plain.to_bytes().unwrap(), bytes);
        assert_eq!(Constraints::from_bytes(&bytes).unwrap(), plain);
        // Files in `default` only: the bytes of a design before modes (see GOLDEN_HEX).
        let one = golden_sample();
        assert_eq!(hex(&one.to_bytes().unwrap()), GOLDEN_HEX);
        assert_eq!(one.modes_bytes().unwrap(), None);
        assert_eq!(
            Constraints::from_bytes(&one.to_bytes().unwrap()).unwrap(),
            one
        );
    }

    #[test]
    fn modes_bytes_round_trip() {
        let c = two_modes_db().snapshot().design.constraints.clone();
        let modes = c.modes_bytes().unwrap().expect("modes are written");
        let mut back = Constraints::from_bytes(&c.to_bytes().unwrap()).unwrap();
        assert_eq!(back.file_modes, ["default"; 3]);
        back.set_modes_bytes(&modes).unwrap();
        assert_eq!(back, *c);
        assert_eq!(back.file_modes, ["func", "scan", "func"]);
    }

    #[test]
    fn crafted_mode_bytes_are_rejected() {
        let c = two_modes_db().snapshot().design.constraints.clone();
        let base = || Constraints::from_bytes(&c.to_bytes().unwrap()).unwrap();
        let enc = |modes: &[&str]| postcard::to_stdvec(&modes.to_vec()).unwrap();
        let mut trailing = enc(&["func", "scan", "func"]);
        trailing.push(0);
        let cases: [(Vec<u8>, &str); 6] = [
            (
                enc(&["default", "default", "default"]),
                "only the mode default",
            ),
            (enc(&["func", "scan"]), "2 modes for 3 constraint files"),
            (enc(&["func", "", "func"]), "empty mode name"),
            (trailing, "canonical form"),
            (Vec::new(), "does not decode"),
            (
                enc(&["func", "scan", "func"])[..4].to_vec(),
                "does not decode",
            ),
        ];
        for (bytes, want) in cases {
            let e = base().set_modes_bytes(&bytes).unwrap_err();
            assert!(e.contains(want), "{e} (wanted {want})");
        }
    }

    #[test]
    fn files_and_modes_stay_the_same_length() {
        let c = two_modes_db().snapshot().design.constraints.clone();
        assert_eq!(c.files.len(), c.file_modes.len());
    }

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        bytes.iter().fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
    }

    const VARIETY_HEX: &str = "020105612e736463470000010b0000320000000000000000000100000000000000000000000000000000000101000000000000000000000000000000000102000000000000000000000000000000000103000000000000000000000000000000000000000000000000000100000000000000010000000000000000000100000000000000010100000000000000000100000000000000010200000000000000000100000000000000010300000000000000000100000000000000000000000000000000020000000000000001000000000000000000020000000000000001010000000000000000020000000000000001020000000000000000020000000000000001030000000000000000020000000000000000000000000000000003000000000000000100000000000000000003000000000000000101000000000000000003000000000000000102000000000000000003000000000000000103000000000000000003000000000000000000000000000000000400000000000000010000000000000000000400000000000000010100000000000000000400000000000000010200000000000000000400000000000000010300000000000000000400000000000000000000000000000000050000000000000001000000000000000000050000000000000001010000000000000000050000000000000001020000000000000000050000000000000001030000000000000000050000000000000000000000000000000006000000000000000100000000000000000006000000000000000101000000000000000006000000000000000102000000000000000006000000000000000103000000000000000006000000000000000000000000000000000700000000000000010000000000000000000700000000000000010100000000000000000700000000000000010200000000000000000700000000000000010300000000000000000700000000000000000000000000000000080000000000000001000000000000000000080000000000000001010000000000000000080000000000000001020000000000000000080000000000000001030000000000000000080000000000000000000000000000000009000000000000000100000000000000000009000000000000000101000000000000000009000000000000000102000000000000000009000000000000000103000000000000000009000000000000000000000000000000000300000003000102000001040000000000000000000000000000000001040000000000000000000101010000000001040000000000000000000202020000000001050000000000000000000000000000010d00000000000000000000000000000001050000000000000000000000000000010d00000000000000000100000000000001050000000000000000000000000000010d00000000000000000200000000000001050000000000000000010000000000010d00000000000000000000000000000001050000000000000000010000000000010d00000000000000000100000000000001050000000000000000010000000000010d00000000000000000200000000000001050000000000000000020000000000010d00000000000000000000000000000001050000000000000000020000000000010d00000000000000000100000000000001050000000000000000020000000000010d000000000000000002000000000000010c0000000100000000000000010c0000000101000000000000010c00000000000000000000010c0101000100000000000000010c0101010100000000000000010c0101020100000000000000010700000000000000000000000000000000000000000107000000000000000000000000000000000100000001070000000000000000000000000000000002000000010701000000000000000000000000000000000000000107010000000000000000000000000000000100000001070100000000000000000000000000000002000000010e00000000000000000004000101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309000001080000000000000000000000000001080000000000000000000100000001080000000000000000000200000001060000000000000106000100000000010600020000000001010000000000000000010200000000000000f03f0000000000010300000000000000000000000109016300000000000000000000010a00000000000000000202000000010f00000000010f010000000110000000000000000000000000000110000000000000000001000000000110000000000000000002000000000111000000000000000000000000011000000000000000000001000000011000000000000000000101000000011000000000000000000201000000011100000000000000000100000001100000000000000000000200000001100000000000000000010200000001100000000000000000020200000001110000000000000000020000000112000000000000000000000001170a755f7061642f2a2f53521870696e20696e736964652074686520706164206d6163726f00000115000000000100010103752f510101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309000001150101010103636c6b0102010100010103752f510101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f320102030900000115020200000100010103752f510101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309000001160100020102752a0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f320102030900000119010200020102752a0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f3201020309000301026e2a0101010103636c6b010472636c6b010466636c6b010201144070696e5f646972656374696f6e203d3d20696e01010101036f663101020101026f32010203090000011a0000000000000000010100000001180a6c69622f63656c6c2f59000000000001180a6c69622f63656c6c2f59010100000001180a6c69622f63656c6c2f59020200";
}
