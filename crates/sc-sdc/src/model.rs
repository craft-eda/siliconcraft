//! Parse model of the SDC reader and writer: typed constraint commands and object queries.
//!
//! Independent of the database: `sc-io::sdc` maps between these types and `craft_db::constraints`.

/// The stored constraints of one or more SDC files, in file order.
#[derive(Debug, Clone, PartialEq, Default)]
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
}

/// One command with its place in a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Constraint {
    /// The index into [`Constraints::files`].
    pub file: u32,
    /// Where the command is in that file.
    pub at: SrcSpan,
    /// The command.
    pub cmd: Cmd,
}

/// A byte range in a constraint file.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct SrcSpan {
    /// The first byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

impl From<crate::Span> for SrcSpan {
    /// A span of an SDC text, which the reader takes up to `u32::MAX` bytes (`IO0001`).
    fn from(s: crate::Span) -> Self {
        let fit = |x: u64| u32::try_from(x).unwrap_or(u32::MAX);
        Self {
            start: fit(s.start),
            end: fit(s.end),
        }
    }
}

/// What an object query looks for.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq)]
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
#[derive(Debug, Clone, PartialEq)]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum MinMax {
    /// Both.
    Both,
    /// Minimum.
    Min,
    /// Maximum.
    Max,
}

/// Which transition a value applies to.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RiseFall {
    /// Both.
    Both,
    /// Rising.
    Rise,
    /// Falling.
    Fall,
}

/// The paths a design rule limit of a clock applies to.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PathClass {
    /// Clock and data paths.
    Both,
    /// Pins of the clock network (`-clock_path`).
    Clock,
    /// Pins that are not on the clock network (`-data_path`).
    Data,
}

/// Which check a value applies to.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SetupHold {
    /// Both.
    Both,
    /// Setup.
    Setup,
    /// Hold.
    Hold,
}

/// Which path timing a value applies to.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum EarlyLate {
    /// Both.
    Both,
    /// Early.
    Early,
    /// Late.
    Late,
}

/// The reference of a multicycle path.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum StartEnd {
    /// The start of the path.
    Start,
    /// The end of the path.
    End,
}

/// The direction of an I/O delay.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum IoDir {
    /// An input delay.
    Input,
    /// An output delay.
    Output,
}

/// What a load value is the capacitance of.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum LoadKind {
    /// The whole net.
    Total,
    /// The pins of the net.
    Pin,
    /// The wire of the net.
    Wire,
}

/// How clock groups exclude each other.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum GroupKind {
    /// No path between the groups is timed.
    Asynchronous,
    /// The clocks are never active together, by logic.
    LogicallyExclusive,
    /// The clocks are never active together, by the board or the chip.
    PhysicallyExclusive,
}

/// A unit declared by `set_units`: a multiplier and a unit name, as `1 ns` or `0.1 pF`.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    /// The multiplier.
    pub multiplier: f64,
    /// The unit name, with the prefix.
    pub unit: String,
}

/// The `-from`, `-to` and `-through` of an exception.
#[derive(Debug, Clone, PartialEq)]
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
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SenseKind {
    /// The clock reaches the sinks with the polarity it has (`-positive`).
    Positive,
    /// The clock reaches the sinks inverted (`-negative`).
    Negative,
    /// The clock stops at the pin (`-stop_propagation`).
    Stop,
}

/// Clocks with the edge they are used at.
#[derive(Debug, Clone, PartialEq)]
pub struct ClockSel {
    /// The edge of the clocks.
    pub edge: RiseFall,
    /// The clocks.
    pub clocks: Vec<ObjSpec>,
}

/// One constraint command.
#[derive(Debug, Clone, PartialEq)]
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
    /// `set_clock_transition`.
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
}
