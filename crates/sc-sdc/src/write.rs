//! `write`: the constraint model as SDC text.
//!
//! The text is the one the reader of this module reads back to the same commands (spans and file
//! indices aside): `write`, then `read`, gives equal [`Cmd`] values. Every command of
//! [`PARSED`](super::PARSED) is written with all its options; the settings that are not SDC
//! commands (`SetIoLatency`, `KnownMissing`) are left out with a diagnostic.
//!
//! Syntax: a name or pattern list is one braced word (`{a b[3]}`), so no substitution applies;
//! a list element is bare unless it needs braces (the rule of `list`). A single query is a
//! bracket, several are `[list ...]`, and names mixed with queries are one quoted word. The
//! reader reads no escapes in lists, so a name with a backslash or an unbalanced brace cannot be
//! written (`SDC0030`). Numbers are the shortest decimal text that reads back to the same
//! `f64`; `-0.0` is `0`. Nothing is written when any command fails.

use super::eval::list_element;
use crate::codes::{SDC0028, SDC0029, SDC0030, SDC0031, SDC0032};
use crate::model::{
    ClockSel, Cmd, Constraints, EarlyLate, GroupKind, IoDir, LoadKind, MinMax, ObjSpec, PathClass,
    PathSpec, Query, QueryKind, RegisterResult, RiseFall, SenseKind, SetupHold, StartEnd, Unit,
};
use sc_api::diag::Diagnostic;

/// The SDC commands the writer emits, one per command of the reader.
pub const WRITTEN: &[&str] = super::constructs::PARSED;

/// The Supported rows `(context, name)` that [`write()`] emits, for the coverage report.
pub const WRITES: &[(&str, &str)] = &[
    ("top", "create_clock"),
    ("top", "create_generated_clock"),
    ("top", "set_clock_latency"),
    ("top", "set_clock_transition"),
    ("top", "set_clock_uncertainty"),
    ("top", "set_clock_groups"),
    ("top", "set_input_delay"),
    ("top", "set_output_delay"),
    ("top", "set_load"),
    ("top", "set_driving_cell"),
    ("top", "set_input_transition"),
    ("top", "set_case_analysis"),
    ("top", "set_ideal_network"),
    ("top", "set_propagated_clock"),
    ("top", "set_max_transition"),
    ("top", "set_max_capacitance"),
    ("top", "set_max_fanout"),
    ("top", "set_false_path"),
    ("top", "set_multicycle_path"),
    ("top", "set_max_delay"),
    ("top", "set_units"),
    ("top", "current_design"),
    ("top", "set_sense"),
    ("top", "set_disable_clock_gating_check"),
    ("top", "set_dont_touch"),
];

/// The text of a written file and what was left out.
#[derive(Debug)]
pub struct Written {
    /// The SDC text.
    pub text: String,
    /// The number of commands written.
    pub commands: u32,
    /// The notes and warnings of the writer.
    pub diags: Vec<Diagnostic>,
}

/// Writes the commands of `c` in order, as SDC 2.2.
///
/// # Errors
///
/// The diagnostics (`SDC0030` to `SDC0032`) of every command that cannot be written.
pub fn write(c: &Constraints) -> Result<Written, Vec<Diagnostic>> {
    let mut w = Writer::default();
    let mut text = String::from("set sdc_version 2.2\n");
    let (mut commands, mut no_sdc, mut declared) = (0_u32, 0_u32, 0_u32);
    let mut first_no_sdc = None;
    for k in &c.cmds {
        match &k.cmd {
            Cmd::SetIoLatency { clock, .. } => {
                no_sdc += 1;
                first_no_sdc.get_or_insert_with(|| w.objects_text(std::slice::from_ref(clock)));
            }
            Cmd::KnownMissing { .. } => declared += 1,
            cmd => {
                if let Some(line) = w.command(cmd) {
                    text.push_str(&line);
                    text.push('\n');
                    commands += 1;
                }
            }
        }
    }
    if !w.errors.is_empty() {
        return Err(w.errors);
    }
    let mut diags = Vec::new();
    if no_sdc > 0 {
        let first = first_no_sdc.and_then(Result::ok).unwrap_or_default();
        diags.push(Diagnostic::new(
            SDC0028,
            format!(
                "{no_sdc} settings of the latency of a clock at the ports are not SDC commands \
                 and are left out (the first is for {first})"
            ),
        ));
    }
    if declared > 0 {
        diags.push(Diagnostic::new(
            SDC0029,
            format!("{declared} declarations of objects the netlist cannot have are left out"),
        ));
    }
    Ok(Written {
        text,
        commands,
        diags,
    })
}

/// The errors found so far.
#[derive(Default)]
struct Writer {
    errors: Vec<Diagnostic>,
}

/// The words of one command.
struct Line {
    words: Vec<String>,
}

impl Line {
    fn new(name: &str) -> Line {
        Line {
            words: vec![name.to_owned()],
        }
    }

    fn flag(&mut self, on: bool, name: &str) {
        if on {
            self.words.push(name.to_owned());
        }
    }

    fn opt(&mut self, name: &str, word: String) {
        self.words.push(name.to_owned());
        self.words.push(word);
    }

    fn pos(&mut self, word: String) {
        self.words.push(word);
    }
}

/// Whether `s` starts as an option does for the reader (`-x`, not `-1` or `-.5`).
fn looks_like_option(s: &str) -> bool {
    s.len() > 1 && s.starts_with('-') && !matches!(s.as_bytes()[1], b'0'..=b'9' | b'.')
}

fn mm(m: MinMax, l: &mut Line) {
    l.flag(m == MinMax::Min, "-min");
    l.flag(m == MinMax::Max, "-max");
}

fn rf(r: RiseFall, l: &mut Line) {
    l.flag(r == RiseFall::Rise, "-rise");
    l.flag(r == RiseFall::Fall, "-fall");
}

fn sh(s: SetupHold, l: &mut Line) {
    l.flag(s == SetupHold::Setup, "-setup");
    l.flag(s == SetupHold::Hold, "-hold");
}

fn path_class(p: PathClass, l: &mut Line) {
    l.flag(p == PathClass::Clock, "-clock_path");
    l.flag(p == PathClass::Data, "-data_path");
}

fn load_kind(k: LoadKind, l: &mut Line) {
    l.flag(k == LoadKind::Pin, "-pin_load");
    l.flag(k == LoadKind::Wire, "-wire_load");
}

fn query_name(k: QueryKind) -> &'static str {
    match k {
        QueryKind::Ports => "get_ports",
        QueryKind::Pins => "get_pins",
        QueryKind::Cells => "get_cells",
        QueryKind::Nets => "get_nets",
        QueryKind::Clocks => "get_clocks",
        QueryKind::AllInputs => "all_inputs",
        QueryKind::AllOutputs => "all_outputs",
        QueryKind::AllRegisters => "all_registers",
        QueryKind::Design => "current_design",
        QueryKind::LibPin => "load_of",
    }
}

type Res<T> = Result<T, Diagnostic>;

fn bad_text(what: &str, text: &str) -> Diagnostic {
    Diagnostic::new(
        SDC0030,
        format!(
            "{what} `{text}` cannot be written: a backslash, an unbalanced brace or a leading \
             dash does not read back as itself"
        ),
    )
}

/// A scalar word: bare when it is plain, else braced.
fn scalar(what: &str, s: &str) -> Res<String> {
    let plain = !s.is_empty()
        && !s.starts_with(['-', '+'])
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./:@%".contains(c));
    if plain {
        return Ok(s.to_owned());
    }
    if looks_like_option(s) {
        return Err(bad_text(what, s));
    }
    list_element(s).ok_or_else(|| bad_text(what, s))
}

/// A braced list word of `items`.
fn list_word(what: &str, items: &[String]) -> Res<String> {
    let mut parts = Vec::with_capacity(items.len());
    for i in items {
        parts.push(list_element(i).ok_or_else(|| bad_text(what, i))?);
    }
    let text = parts.join(" ");
    if looks_like_option(&text) {
        return Err(bad_text(what, &text));
    }
    Ok(format!("{{{text}}}"))
}

fn num(command: &str, v: f64) -> Res<String> {
    if !v.is_finite() {
        return Err(Diagnostic::new(
            SDC0031,
            format!("a value of `{command}` is not a finite number"),
        ));
    }
    Ok(if v == 0.0 {
        "0".to_owned()
    } else {
        format!("{v}")
    })
}

fn missing(command: &str, part: &str) -> Diagnostic {
    Diagnostic::new(SDC0032, format!("`{command}` cannot be written: {part}"))
}

fn unit(command: &str, u: &Unit) -> Res<String> {
    let text = if u.multiplier.to_bits() == 1.0_f64.to_bits() {
        u.unit.clone()
    } else {
        format!("{}{}", num(command, u.multiplier)?, u.unit)
    };
    scalar("the unit", &text)
}

impl Writer {
    /// The text of an object list as one word.
    fn objects_text(&mut self, list: &[ObjSpec]) -> Res<String> {
        let names: Vec<&str> = list
            .iter()
            .filter_map(|o| match o {
                ObjSpec::Name { text, .. } => Some(text.as_str()),
                ObjSpec::Query(_) => None,
            })
            .collect();
        if names.len() == list.len() {
            let items: Vec<String> = names.into_iter().map(str::to_owned).collect();
            return list_word("the name", &items);
        }
        if names.is_empty() {
            let mut brackets = Vec::with_capacity(list.len());
            for o in list {
                if let ObjSpec::Query(q) = o {
                    brackets.push(self.query(q)?);
                }
            }
            return Ok(if let [one] = brackets.as_slice() {
                one.clone()
            } else {
                format!("[list {}]", brackets.join(" "))
            });
        }
        // Names with queries: one quoted word.
        let mut parts = Vec::with_capacity(list.len());
        for o in list {
            match o {
                ObjSpec::Name { text, .. } => {
                    let ok = !text.is_empty()
                        && !text.contains(|c: char| c.is_whitespace() || "\"$[]\\;{}".contains(c));
                    if !ok || looks_like_option(text) {
                        return Err(bad_text("the name in a list with queries", text));
                    }
                    parts.push(text.clone());
                }
                ObjSpec::Query(q) => parts.push(self.query(q)?),
            }
        }
        Ok(format!("\"{}\"", parts.join(" ")))
    }

    /// A query as a bracket.
    fn query(&mut self, q: &Query) -> Res<String> {
        let mut l = Line::new(query_name(q.kind));
        match q.kind {
            QueryKind::Design => {}
            QueryKind::LibPin => {
                for p in &q.patterns {
                    l.pos(scalar("the library pin", p)?);
                }
            }
            kind => {
                let get = !matches!(
                    kind,
                    QueryKind::AllInputs | QueryKind::AllOutputs | QueryKind::AllRegisters
                );
                if get {
                    l.flag(q.regexp, "-regexp");
                    l.flag(q.nocase, "-nocase");
                    l.flag(q.hierarchical, "-hierarchical");
                }
                l.flag(q.leaf, "-leaf");
                l.flag(q.segments, "-segments");
                if let Some(r) = q.reg_result {
                    l.flag(
                        true,
                        match r {
                            RegisterResult::Cells => "-cells",
                            RegisterResult::DataPins => "-data_pins",
                            RegisterResult::ClockPins => "-clock_pins",
                            RegisterResult::OutputPins => "-output_pins",
                        },
                    );
                }
                for (name, clocks) in [
                    ("-clock", &q.reg_clocks),
                    ("-rise_clock", &q.reg_rise_clocks),
                    ("-fall_clock", &q.reg_fall_clocks),
                ] {
                    if !clocks.is_empty() {
                        l.opt(name, list_word("the clock", clocks)?);
                    }
                }
                if let Some(f) = &q.filter {
                    l.opt("-filter", scalar("the filter", f)?);
                }
                if !q.of_objects.is_empty() {
                    l.opt("-of_objects", self.objects_text(&q.of_objects)?);
                }
                if !q.patterns.is_empty() {
                    l.pos(list_word("the pattern", &q.patterns)?);
                }
                for o in &q.objects {
                    l.pos(self.objects_text(std::slice::from_ref(o))?);
                }
            }
        }
        Ok(format!("[{}]", l.words.join(" ")))
    }

    fn objs(&mut self, l: &mut Line, list: &[ObjSpec]) -> Res<()> {
        let w = self.objects_text(list)?;
        l.pos(w);
        Ok(())
    }

    fn opt_objs(&mut self, l: &mut Line, name: &str, list: &[ObjSpec]) -> Res<()> {
        if !list.is_empty() {
            let w = self.objects_text(list)?;
            l.opt(name, w);
        }
        Ok(())
    }

    fn sel(&mut self, l: &mut Line, names: [&str; 3], s: &ClockSel) -> Res<()> {
        let name = match s.edge {
            RiseFall::Both => names[0],
            RiseFall::Rise => names[1],
            RiseFall::Fall => names[2],
        };
        self.opt_objs(l, name, &s.clocks)
    }

    fn path(&mut self, l: &mut Line, command: &str, rf_end: RiseFall, p: &PathSpec) -> Res<()> {
        self.opt_objs(l, "-from", &p.from)?;
        if p.through.len() != p.through_rf.len() {
            return Err(missing(
                command,
                "the `-through` lists and their transitions differ in number",
            ));
        }
        for (t, r) in p.through.iter().zip(&p.through_rf) {
            let name = match r {
                RiseFall::Both => "-through",
                RiseFall::Rise => "-rise_through",
                RiseFall::Fall => "-fall_through",
            };
            self.opt_objs(l, name, t)?;
        }
        if p.to.is_empty() && rf_end != RiseFall::Both {
            return Err(missing(
                command,
                "a transition at the end point needs an end point",
            ));
        }
        let name = match rf_end {
            RiseFall::Both => "-to",
            RiseFall::Rise => "-rise_to",
            RiseFall::Fall => "-fall_to",
        };
        self.opt_objs(l, name, &p.to)
    }

    /// The line of one command, or `None` after an error (which is kept).
    fn command(&mut self, cmd: &Cmd) -> Option<String> {
        match self.build(cmd) {
            Ok(l) => Some(l.words.join(" ")),
            Err(d) => {
                self.errors.push(d);
                None
            }
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per command")]
    fn build(&mut self, cmd: &Cmd) -> Res<Line> {
        Ok(match cmd {
            Cmd::CurrentDesign { name } => {
                let mut l = Line::new("current_design");
                l.pos(scalar("the design name", name)?);
                l
            }
            Cmd::SetUnits {
                time,
                capacitance,
                resistance,
                voltage,
                current,
                power,
            } => {
                let mut l = Line::new("set_units");
                for (o, u) in [
                    ("-time", time),
                    ("-capacitance", capacitance),
                    ("-resistance", resistance),
                    ("-voltage", voltage),
                    ("-current", current),
                    ("-power", power),
                ] {
                    if let Some(u) = u {
                        l.opt(o, unit("set_units", u)?);
                    }
                }
                l
            }
            Cmd::CreateClock {
                name,
                period,
                waveform,
                sources,
                add,
            } => {
                let mut l = Line::new("create_clock");
                if let Some(n) = name {
                    l.opt("-name", scalar("the clock name", n)?);
                }
                l.opt("-period", num("create_clock", *period)?);
                if let Some(w) = waveform {
                    let items = w
                        .iter()
                        .map(|x| num("create_clock", *x))
                        .collect::<Res<Vec<_>>>()?;
                    l.opt("-waveform", list_word("the waveform", &items)?);
                }
                l.flag(*add, "-add");
                if !sources.is_empty() {
                    self.objs(&mut l, sources)?;
                }
                l
            }
            Cmd::CreateGeneratedClock {
                name,
                source,
                master,
                divide_by,
                multiply_by,
                edges,
                invert,
                add,
                targets,
            } => {
                let mut l = Line::new("create_generated_clock");
                if let Some(n) = name {
                    l.opt("-name", scalar("the clock name", n)?);
                }
                self.opt_objs(&mut l, "-source", source)?;
                if let Some(m) = master {
                    self.opt_objs(&mut l, "-master_clock", std::slice::from_ref(m))?;
                }
                if let Some(d) = divide_by {
                    l.opt("-divide_by", d.to_string());
                }
                if let Some(m) = multiply_by {
                    l.opt("-multiply_by", m.to_string());
                }
                if let Some(e) = edges {
                    let items: Vec<String> = e.iter().map(u32::to_string).collect();
                    l.opt("-edges", list_word("the edges", &items)?);
                }
                l.flag(*invert, "-invert");
                l.flag(*add, "-add");
                self.objs(&mut l, targets)?;
                l
            }
            Cmd::SetClockLatency {
                value,
                source,
                rf: r,
                mm: m,
                el,
                clocks,
                objects,
            } => {
                let mut l = Line::new("set_clock_latency");
                l.flag(*source, "-source");
                rf(*r, &mut l);
                mm(*m, &mut l);
                l.flag(*el == EarlyLate::Early, "-early");
                l.flag(*el == EarlyLate::Late, "-late");
                self.opt_objs(&mut l, "-clock", clocks)?;
                l.pos(num("set_clock_latency", *value)?);
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetClockTransition {
                value,
                rf: r,
                mm: m,
                clocks,
            } => {
                let mut l = Line::new("set_clock_transition");
                rf(*r, &mut l);
                mm(*m, &mut l);
                l.pos(num("set_clock_transition", *value)?);
                self.objs(&mut l, clocks)?;
                l
            }
            Cmd::SetClockUncertainty {
                value,
                sh: s,
                from,
                to,
                objects,
            } => {
                let mut l = Line::new("set_clock_uncertainty");
                sh(*s, &mut l);
                if let Some(f) = from {
                    self.sel(&mut l, ["-from", "-rise_from", "-fall_from"], f)?;
                }
                if let Some(t) = to {
                    self.sel(&mut l, ["-to", "-rise_to", "-fall_to"], t)?;
                }
                l.pos(num("set_clock_uncertainty", *value)?);
                if !objects.is_empty() {
                    self.objs(&mut l, objects)?;
                }
                l
            }
            Cmd::SetClockGroups {
                name,
                kind,
                groups,
                allow_paths,
            } => {
                let mut l = Line::new("set_clock_groups");
                if let Some(n) = name {
                    l.opt("-name", scalar("the group name", n)?);
                }
                l.flag(*kind == GroupKind::Asynchronous, "-asynchronous");
                l.flag(
                    *kind == GroupKind::LogicallyExclusive,
                    "-logically_exclusive",
                );
                l.flag(
                    *kind == GroupKind::PhysicallyExclusive,
                    "-physically_exclusive",
                );
                l.flag(*allow_paths, "-allow_paths");
                for g in groups {
                    self.opt_objs(&mut l, "-group", g)?;
                }
                l
            }
            Cmd::SetIoDelay {
                dir,
                value,
                clock,
                clock_fall,
                add_delay,
                source_latency_included,
                network_latency_included,
                reference_pin,
                rf: r,
                mm: m,
                ports,
            } => {
                let name = match dir {
                    IoDir::Input => "set_input_delay",
                    IoDir::Output => "set_output_delay",
                };
                let Some(clock) = clock else {
                    return Err(missing(name, "the reader needs a clock"));
                };
                let mut l = Line::new(name);
                self.opt_objs(&mut l, "-clock", std::slice::from_ref(clock))?;
                l.flag(*clock_fall, "-clock_fall");
                l.flag(*add_delay, "-add_delay");
                l.flag(*source_latency_included, "-source_latency_included");
                l.flag(*network_latency_included, "-network_latency_included");
                if let Some(p) = reference_pin {
                    self.opt_objs(&mut l, "-reference_pin", std::slice::from_ref(p))?;
                }
                rf(*r, &mut l);
                mm(*m, &mut l);
                l.pos(num(name, *value)?);
                self.objs(&mut l, ports)?;
                l
            }
            Cmd::SetLoad {
                value,
                mm: m,
                kind,
                objects,
            } => {
                let mut l = Line::new("set_load");
                mm(*m, &mut l);
                load_kind(*kind, &mut l);
                l.pos(num("set_load", *value)?);
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetLoadOf {
                lib_pin,
                mm: m,
                kind,
                objects,
            } => {
                let mut l = Line::new("set_load");
                mm(*m, &mut l);
                load_kind(*kind, &mut l);
                l.pos(format!("[load_of {}]", scalar("the library pin", lib_pin)?));
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetDontTouch { value, objects } => {
                let mut l = Line::new("set_dont_touch");
                self.objs(&mut l, objects)?;
                l.pos(if *value { "true" } else { "false" }.to_string());
                l
            }
            Cmd::SetDrivingCell {
                lib_cell,
                library,
                pin,
                from_pin,
                rf: r,
                mm: m,
                input_transition_rise,
                input_transition_fall,
                ports,
            } => {
                let mut l = Line::new("set_driving_cell");
                l.opt("-lib_cell", scalar("the library cell", lib_cell)?);
                for (o, v) in [
                    ("-library", library),
                    ("-pin", pin),
                    ("-from_pin", from_pin),
                ] {
                    if let Some(v) = v {
                        l.opt(o, scalar("the name", v)?);
                    }
                }
                rf(*r, &mut l);
                mm(*m, &mut l);
                for (o, v) in [
                    ("-input_transition_rise", input_transition_rise),
                    ("-input_transition_fall", input_transition_fall),
                ] {
                    if let Some(v) = v {
                        l.opt(o, num("set_driving_cell", *v)?);
                    }
                }
                self.objs(&mut l, ports)?;
                l
            }
            Cmd::SetInputTransition {
                value,
                rf: r,
                mm: m,
                ports,
            } => {
                let mut l = Line::new("set_input_transition");
                rf(*r, &mut l);
                mm(*m, &mut l);
                l.pos(num("set_input_transition", *value)?);
                self.objs(&mut l, ports)?;
                l
            }
            Cmd::SetFalsePath { sh: s, rf: r, path } => {
                let mut l = Line::new("set_false_path");
                sh(*s, &mut l);
                self.path(&mut l, "set_false_path", *r, path)?;
                l
            }
            Cmd::SetMulticyclePath {
                multiplier,
                sh: s,
                rf: r,
                reference,
                path,
            } => {
                let mut l = Line::new("set_multicycle_path");
                if let Some(s) = s {
                    l.flag(matches!(s, SetupHold::Setup | SetupHold::Both), "-setup");
                    l.flag(matches!(s, SetupHold::Hold | SetupHold::Both), "-hold");
                }
                l.flag(*reference == Some(StartEnd::Start), "-start");
                l.flag(*reference == Some(StartEnd::End), "-end");
                l.pos(multiplier.to_string());
                self.path(&mut l, "set_multicycle_path", *r, path)?;
                l
            }
            Cmd::SetMaxDelay { value, rf: r, path } => {
                let mut l = Line::new("set_max_delay");
                l.pos(num("set_max_delay", *value)?);
                self.path(&mut l, "set_max_delay", *r, path)?;
                l
            }
            Cmd::SetIdealNetwork {
                no_propagate,
                objects,
            } => {
                let mut l = Line::new("set_ideal_network");
                l.flag(*no_propagate, "-no_propagate");
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetMaxTransition {
                value,
                rf: r,
                path,
                objects,
            } => {
                let mut l = Line::new("set_max_transition");
                path_class(*path, &mut l);
                rf(*r, &mut l);
                l.pos(num("set_max_transition", *value)?);
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetMaxCapacitance {
                value,
                path,
                objects,
            } => {
                let mut l = Line::new("set_max_capacitance");
                path_class(*path, &mut l);
                l.pos(num("set_max_capacitance", *value)?);
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetMaxFanout { value, objects } => {
                let mut l = Line::new("set_max_fanout");
                l.pos(num("set_max_fanout", *value)?);
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetCaseAnalysis { value, objects } => {
                let mut l = Line::new("set_case_analysis");
                l.pos(if *value { "1" } else { "0" }.to_owned());
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetPropagatedClock { objects } => {
                let mut l = Line::new("set_propagated_clock");
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetSense {
                kind,
                path,
                clocks,
                clock_leaf,
                pins,
            } => {
                let mut l = Line::new("set_sense");
                l.flag(*kind == SenseKind::Positive, "-positive");
                l.flag(*kind == SenseKind::Negative, "-negative");
                l.flag(*kind == SenseKind::Stop, "-stop_propagation");
                match path {
                    PathClass::Both => {}
                    PathClass::Clock => l.opt("-type", "clock".to_owned()),
                    PathClass::Data => l.opt("-type", "data".to_owned()),
                }
                self.opt_objs(&mut l, "-clocks", clocks)?;
                l.flag(*clock_leaf, "-clock_leaf");
                self.objs(&mut l, pins)?;
                l
            }
            Cmd::SetDisableClockGatingCheck { objects } => {
                let mut l = Line::new("set_disable_clock_gating_check");
                self.objs(&mut l, objects)?;
                l
            }
            Cmd::SetIoLatency { .. } | Cmd::KnownMissing { .. } => {
                return Err(missing("a setting", "it is not an SDC command"));
            }
        })
    }
}
