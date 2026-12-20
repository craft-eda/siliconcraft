//! The per-command parsers.
//!
//! A parser reads the arguments of one evaluated command into a [`Cmd`]. Options are looked
//! up in the construct table of the command: an unknown one is `SDC0006`, an error row is
//! `SDC0002`, an ignored one is a folded note and the rest of the command is kept. Numbers
//! are parsed from their text with [`Num::parse`], so a value that is not finite is
//! `SDC0005`.
//!
//! A parser stops at the first problem of its command after the option scan; the scan
//! itself reports every bad option.

#![allow(
    clippy::many_single_char_names,
    reason = "`a` is the arguments, `c` the command, `v` a word"
)]

use super::constructs::{Expanded, expand_option, find};
use super::eval::{Command, Value, split_list};
use super::scope::{Scope, flat_name};
use crate::codes::{
    SDC0002, SDC0003, SDC0005, SDC0006, SDC0010, SDC0011, SDC0014, SDC0016, SDC0017, SDC0020,
    SDC0021, SDC0022, SDC0023, SDC0026,
};
use crate::coverage::{Support, Tally};
use crate::model::{
    ClockSel, Cmd, EarlyLate, GroupKind, IoDir, LoadKind, MinMax, ObjSpec, PathClass, PathSpec,
    QueryKind, RiseFall, SenseKind, SetupHold, SrcSpan, StartEnd, Unit,
};
use crate::num::Num;
use crate::{Span, Spanned};
use sc_api::diag::{Code, Diagnostic};
use std::rc::Rc;

/// A problem was reported; the command is dropped.
pub(super) struct Failed;

type Res<T> = Result<T, Failed>;

/// What parsers share: the source, the diagnostics and the folded notes.
pub(super) struct Cx<'a> {
    pub src: &'a [u8],
    pub file: &'a str,
    pub diags: Vec<Diagnostic>,
    pub tally: Tally,
    /// The current instance and separator of the command being read.
    pub scope: Rc<Scope>,
}

pub(super) type ParseFn = fn(&mut Cx<'_>, &Command) -> Res<Cmd>;

/// One parser per command in `PARSED`.
pub(super) const PARSERS: &[(&str, ParseFn)] = &[
    ("create_clock", create_clock),
    ("create_generated_clock", create_generated_clock),
    ("set_clock_latency", set_clock_latency),
    ("set_clock_transition", set_clock_transition),
    ("set_clock_uncertainty", set_clock_uncertainty),
    ("set_clock_groups", set_clock_groups),
    ("set_input_delay", |cx, c| io_delay(cx, c, IoDir::Input)),
    ("set_output_delay", |cx, c| io_delay(cx, c, IoDir::Output)),
    ("set_load", set_load),
    ("set_driving_cell", set_driving_cell),
    ("set_input_transition", set_input_transition),
    ("set_case_analysis", set_case_analysis),
    ("set_ideal_network", set_ideal_network),
    ("set_propagated_clock", set_propagated_clock),
    ("set_max_transition", set_max_transition),
    ("set_max_capacitance", set_max_capacitance),
    ("set_max_fanout", set_max_fanout),
    ("set_false_path", set_false_path),
    ("set_multicycle_path", set_multicycle_path),
    ("set_max_delay", set_max_delay),
    ("set_units", set_units),
    ("current_design", current_design),
    ("set_sense", set_sense),
    (
        "set_disable_clock_gating_check",
        set_disable_clock_gating_check,
    ),
    ("set_dont_touch", set_dont_touch),
];

fn src_span(s: Span) -> SrcSpan {
    SrcSpan {
        start: s.start,
        end: s.end,
    }
}

/// An element of a flattened word.
enum Flat {
    Str(Spanned<String>),
    Obj(ObjSpec),
}

impl Cx<'_> {
    fn fail<T>(&mut self, code: Code, msg: impl Into<String>, at: Span) -> Res<T> {
        self.diags
            .push(Diagnostic::new(code, msg).at(at.loc(self.file)));
        Err(Failed)
    }

    /// The elements of a word: a string is split as a Tcl list.
    fn flat(&mut self, v: &Value, out: &mut Vec<Flat>) -> Res<()> {
        match v {
            Value::Str(s) => match split_list(self.src, s, self.file) {
                Ok(items) => {
                    out.extend(items.into_iter().map(Flat::Str));
                    Ok(())
                }
                Err(d) => {
                    self.diags.push(d);
                    Err(Failed)
                }
            },
            Value::Objects(o) => {
                out.extend(o.value.iter().cloned().map(Flat::Obj));
                Ok(())
            }
        }
    }

    /// A list of objects or names. May be empty.
    fn objects(&mut self, v: &Value) -> Res<Vec<ObjSpec>> {
        let mut flat = Vec::new();
        self.flat(v, &mut flat)?;
        let mut out = Vec::with_capacity(flat.len());
        for f in flat {
            out.push(match f {
                Flat::Obj(o) => o,
                Flat::Str(s) => self.name(&s)?,
            });
        }
        Ok(out)
    }

    /// A bare name. Below the top it has no kind and cannot be resolved (`SDC0016`). Under a
    /// separator other than `/` it could be a port or a clock, which have no levels, so a name
    /// with a `/`, a backslash or the separator is `SDC0017`; it is never rewritten.
    fn name(&mut self, s: &Spanned<String>) -> Res<ObjSpec> {
        let scope = Rc::clone(&self.scope);
        if !scope.instance.is_root() {
            let m = format!(
                "the name `{}` has no kind when it is read, so it cannot be resolved relative \
                 to the current instance `{}`; write the objects with `get_cells`, `get_pins` \
                 or `get_nets`, or return to the top with `current_instance`",
                s.value,
                scope.short()
            );
            return self.fail(SDC0016, m, s.span);
        }
        if let Err(m) = flat_name(&s.value, scope.sep) {
            return self.fail(SDC0017, m, s.span);
        }
        Ok(ObjSpec::Name {
            text: s.value.clone(),
            at: src_span(s.span),
        })
    }

    /// A list of objects with at least one element.
    fn some_objects(&mut self, v: &Value, what: &str) -> Res<Vec<ObjSpec>> {
        let o = self.objects(v)?;
        if o.is_empty() {
            return self.fail(SDC0010, format!("{what} is an empty list"), v.span());
        }
        Ok(o)
    }

    /// A non-empty list of clock names or clock queries. Any other object is `SDC0005` at
    /// its span.
    fn clock_objects(&mut self, v: &Value, what: &str) -> Res<Vec<ObjSpec>> {
        let o = self.some_objects(v, what)?;
        for x in &o {
            let (ok, at) = match x {
                ObjSpec::Name { at, .. } => (true, *at),
                ObjSpec::Query(q) => (q.kind == QueryKind::Clocks, q.at),
            };
            if !ok {
                let m = format!("{what} takes clocks, not other objects");
                return self.fail(
                    SDC0005,
                    m,
                    Span {
                        start: at.start,
                        end: at.end,
                    },
                );
            }
        }
        Ok(o)
    }

    /// Exactly one clock.
    fn one_clock(&mut self, v: &Value, what: &str) -> Res<ObjSpec> {
        let mut o = self.clock_objects(v, what)?;
        let many = matches!(o.as_slice(), [ObjSpec::Query(q)] if q.patterns.len() > 1);
        if o.len() != 1 || many {
            return self.fail(SDC0005, format!("{what} needs exactly one clock"), v.span());
        }
        Ok(o.remove(0))
    }

    /// Exactly one pin or port name or query that names one object.
    fn one_object(&mut self, v: &Value, what: &str) -> Res<ObjSpec> {
        let mut o = self.objects(v)?;
        let many = matches!(o.as_slice(), [ObjSpec::Query(q)] if q.patterns.len() > 1);
        if o.len() != 1 || many {
            return self.fail(
                SDC0005,
                format!("{what} needs exactly one object"),
                v.span(),
            );
        }
        Ok(o.remove(0))
    }

    fn string(&mut self, v: &Value, what: &str) -> Res<String> {
        match v {
            Value::Str(s) if !s.value.is_empty() => Ok(s.value.clone()),
            _ => self.fail(SDC0005, format!("{what} must be a name"), v.span()),
        }
    }

    fn number(&mut self, v: &Value, what: &str) -> Res<f64> {
        if let Value::Str(s) = v
            && let Some(n) = Num::parse(s.value.trim())
        {
            return Ok(n.value);
        }
        self.fail(SDC0005, format!("{what} must be a finite number"), v.span())
    }

    /// A non-negative whole number of at least `min`.
    fn uint(&mut self, v: &Value, what: &str, min: u32) -> Res<u32> {
        let x = self.number(v, what)?;
        if x.fract() == 0.0 && x >= f64::from(min) && x <= f64::from(u32::MAX) {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            return Ok(x as u32);
        }
        self.fail(
            SDC0005,
            format!("{what} must be a whole number of at least {min}"),
            v.span(),
        )
    }

    fn numbers(&mut self, v: &Value, what: &str) -> Res<Vec<f64>> {
        let mut flat = Vec::new();
        self.flat(v, &mut flat)?;
        let mut out = Vec::new();
        for f in flat {
            let Flat::Str(s) = f else {
                return self.fail(SDC0005, format!("{what} must be numbers"), v.span());
            };
            out.push(self.number(&Value::Str(s), what)?);
        }
        Ok(out)
    }

    fn uints(&mut self, v: &Value, what: &str) -> Res<Vec<u32>> {
        let mut flat = Vec::new();
        self.flat(v, &mut flat)?;
        let mut out = Vec::new();
        for f in flat {
            let Flat::Str(s) = f else {
                return self.fail(SDC0005, format!("{what} must be numbers"), v.span());
            };
            out.push(self.uint(&Value::Str(s), what, 1)?);
        }
        Ok(out)
    }
}

/// One option found in a command.
struct Opt<'v> {
    name: &'v str,
    span: Span,
    val: Option<&'v Value>,
}

/// The options and positional arguments of a command.
struct Args<'v> {
    cmd: &'v Command,
    opts: Vec<Opt<'v>>,
    pos: Vec<&'v Value>,
}

/// True for text that is an option: it starts with `-` and the next character is not a digit
/// or a point, so `-1e999` is a (bad) value, not an option. The evaluator uses this rule for
/// query arguments too.
pub(super) fn is_option_text(s: &str) -> bool {
    s.len() > 1 && s.starts_with('-') && !matches!(s.as_bytes()[1], b'0'..=b'9' | b'.')
}

/// The word as an option, when it is one.
fn is_option(v: &Value) -> Option<&Spanned<String>> {
    match v {
        Value::Str(s) if is_option_text(&s.value) => Some(s),
        _ => None,
    }
}

/// Splits the arguments of `c` into options and positional words. `flags` take no value and
/// every other option takes one; `repeat` options may appear more than once. Every bad
/// option is reported.
fn scan<'v>(cx: &mut Cx<'_>, c: &'v Command, flags: &[&str], repeat: &[&str]) -> Res<Args<'v>> {
    let cmd = c.name.value.as_str();
    let mut a = Args {
        cmd: c,
        opts: Vec::new(),
        pos: Vec::new(),
    };
    let mut bad = false;
    let mut it = c.args.iter();
    while let Some(v) = it.next() {
        let Some(o) = is_option(v) else {
            a.pos.push(v);
            continue;
        };
        let mut name = o.value.as_str();
        match expand_option(cmd, name) {
            Expanded::Exact | Expanded::Unknown => {}
            Expanded::Short(full) => {
                let m = format!("option `{name}` of `{cmd}` is read as `{full}`");
                let payload = serde_json::json!({"context": cmd, "written": name, "option": full});
                cx.diags.push(
                    Diagnostic::new(SDC0022, m)
                        .at(o.span.loc(cx.file))
                        .with_payload(payload),
                );
                name = full;
            }
            Expanded::Ambiguous(names) => {
                let m = format!(
                    "option `{name}` of `{cmd}` is not clear: it starts `{}`",
                    names.join("`, `")
                );
                let _: Res<()> = cx.fail(SDC0026, m, o.span);
                bad = true;
                continue;
            }
        }
        match find(cmd, name) {
            None => {
                let m = format!("`{cmd}` has no option `{name}`");
                let _: Res<()> = cx.fail(SDC0006, m, o.span);
                bad = true;
            }
            Some(row) if row.support == Support::Error => {
                let m = format!("option `{name}` of `{cmd}` is not supported: {}", row.note);
                let _: Res<()> = cx.fail(SDC0002, m, o.span);
                bad = true;
            }
            Some(row) => {
                let val = if flags.contains(&name) {
                    None
                } else if let Some(v) = it.next() {
                    Some(v)
                } else {
                    let m = format!("option `{name}` of `{cmd}` needs a value");
                    let _: Res<()> = cx.fail(SDC0010, m, o.span);
                    bad = true;
                    continue;
                };
                if row.support == Support::Ignored {
                    cx.tally.ignored(SDC0003, cmd, name, o.span, row.note);
                    continue;
                }
                if val.is_none() && a.opts.iter().any(|p| p.name == name) {
                    let m = format!("flag `{name}` of `{cmd}` is given more than once");
                    let payload = serde_json::json!({"context": cmd, "flag": name});
                    cx.diags.push(
                        Diagnostic::new(SDC0023, m)
                            .at(o.span.loc(cx.file))
                            .with_payload(payload),
                    );
                    continue;
                }
                if a.opts.iter().any(|p| p.name == name) && !repeat.contains(&name) {
                    let m = format!("option `{name}` of `{cmd}` is given more than once");
                    let _: Res<()> = cx.fail(SDC0014, m, o.span);
                    bad = true;
                    continue;
                }
                a.opts.push(Opt {
                    name,
                    span: o.span,
                    val,
                });
            }
        }
    }
    if bad { Err(Failed) } else { Ok(a) }
}

impl<'v> Args<'v> {
    fn has(&self, name: &str) -> bool {
        self.opts.iter().any(|o| o.name == name)
    }

    fn opt(&self, name: &str) -> Option<&Opt<'v>> {
        self.opts.iter().find(|o| o.name == name)
    }

    fn val(&self, name: &str) -> Option<&'v Value> {
        self.opt(name).and_then(|o| o.val)
    }

    fn all(&self, name: &str) -> Vec<&'v Value> {
        self.opts
            .iter()
            .filter(|o| o.name == name)
            .filter_map(|o| o.val)
            .collect()
    }

    fn span(&self, name: &str) -> Span {
        self.opt(name).map_or(self.cmd.at, |o| o.span)
    }

    /// The positional word `i`, required.
    fn need(&self, cx: &mut Cx<'_>, i: usize, what: &str) -> Res<&'v Value> {
        match self.pos.get(i) {
            Some(v) => Ok(v),
            None => cx.fail(
                SDC0010,
                format!("`{}` needs {what}", self.cmd.name.value),
                self.cmd.at,
            ),
        }
    }

    /// No more than `n` positional words.
    fn at_most(&self, cx: &mut Cx<'_>, n: usize) -> Res<()> {
        match self.pos.get(n) {
            Some(v) => cx.fail(
                SDC0014,
                format!("`{}` takes no argument here", self.cmd.name.value),
                v.span(),
            ),
            None => Ok(()),
        }
    }

    /// Two options that cannot be given together.
    fn exclude(&self, cx: &mut Cx<'_>, a: &str, b: &str) -> Res<()> {
        if self.has(a) && self.has(b) {
            let m = format!("`{a}` and `{b}` exclude each other");
            let (sa, sb) = (self.span(a), self.span(b));
            return cx.fail(SDC0011, m, if sa.start > sb.start { sa } else { sb });
        }
        Ok(())
    }

    /// `at most one of` the options.
    fn at_most_one(&self, cx: &mut Cx<'_>, names: &[&str]) -> Res<()> {
        let given: Vec<&str> = names.iter().copied().filter(|n| self.has(n)).collect();
        if let [a, b, ..] = given[..] {
            return self.exclude(cx, a, b);
        }
        Ok(())
    }

    fn pick<T: Copy>(&self, a: &str, b: &str, only_a: T, only_b: T, both: T) -> T {
        match (self.has(a), self.has(b)) {
            (true, false) => only_a,
            (false, true) => only_b,
            _ => both,
        }
    }

    fn mm(&self) -> MinMax {
        self.pick("-min", "-max", MinMax::Min, MinMax::Max, MinMax::Both)
    }

    fn rf(&self) -> RiseFall {
        self.pick(
            "-rise",
            "-fall",
            RiseFall::Rise,
            RiseFall::Fall,
            RiseFall::Both,
        )
    }

    fn sh(&self) -> SetupHold {
        self.pick(
            "-setup",
            "-hold",
            SetupHold::Setup,
            SetupHold::Hold,
            SetupHold::Both,
        )
    }

    fn name(&self, cx: &mut Cx<'_>, opt: &str) -> Res<Option<String>> {
        self.val(opt).map(|v| cx.string(v, opt)).transpose()
    }
}

fn create_clock(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-add"], &[])?;
    a.at_most(cx, 1)?;
    let Some(p) = a.val("-period") else {
        return cx.fail(SDC0010, "`create_clock` needs `-period`", c.at);
    };
    let period = cx.number(p, "the period")?;
    if period <= 0.0 {
        return cx.fail(SDC0005, "the period must be above zero", p.span());
    }
    let name = a.name(cx, "-name")?;
    let waveform = match a.val("-waveform") {
        Some(w) => {
            let e = cx.numbers(w, "the waveform")?;
            // SDC 2.2 (p17) names the edge list but gives no bounds; these follow common practice.
            let first = e.first().copied().unwrap_or(0.0);
            let bad = e.len() < 2
                || e.len() % 2 != 0
                || first < 0.0
                || e.windows(2).any(|p| p[0] >= p[1])
                || e.iter().any(|x| *x >= first + period);
            if bad {
                let m = "the waveform needs an even number of increasing edge times (rise, fall, ...), \
                         at least two, the first not negative and all within one period of it";
                return cx.fail(SDC0005, m, w.span());
            }
            Some(e)
        }
        None => None,
    };
    let sources = match a.pos.first() {
        Some(v) => cx.some_objects(v, "the source list")?,
        None => Vec::new(),
    };
    if sources.is_empty() && name.is_none() {
        return cx.fail(SDC0010, "a virtual clock needs `-name`", c.at);
    }
    if a.has("-add") && name.is_none() {
        let m = "`-add` needs `-name`";
        return cx.fail(SDC0010, m, a.span("-add"));
    }
    Ok(Cmd::CreateClock {
        name,
        period,
        waveform,
        sources,
        add: a.has("-add"),
    })
}

fn create_generated_clock(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-invert", "-add"], &[])?;
    a.at_most(cx, 1)?;
    a.exclude(cx, "-divide_by", "-multiply_by")?;
    a.exclude(cx, "-divide_by", "-edges")?;
    a.exclude(cx, "-multiply_by", "-edges")?;
    let Some(s) = a.val("-source") else {
        return cx.fail(SDC0010, "`create_generated_clock` needs `-source`", c.at);
    };
    let source = cx.some_objects(s, "`-source`")?;
    let targets = {
        let t = a.need(cx, 0, "the pins or ports of the clock")?;
        cx.some_objects(t, "the target list")?
    };
    if !(a.has("-divide_by") || a.has("-multiply_by") || a.has("-edges")) {
        let m = "`create_generated_clock` needs one of `-divide_by`, `-multiply_by` and `-edges`";
        return cx.fail(SDC0010, m, c.at);
    }
    let name = a.name(cx, "-name")?;
    if a.has("-add") && name.is_none() {
        return cx.fail(SDC0010, "`-add` needs `-name`", a.span("-add"));
    }
    let master = a
        .val("-master_clock")
        .map(|v| cx.one_clock(v, "`-master_clock`"))
        .transpose()?;
    let divide_by = a
        .val("-divide_by")
        .map(|v| cx.uint(v, "`-divide_by`", 1))
        .transpose()?;
    let multiply_by = a
        .val("-multiply_by")
        .map(|v| cx.uint(v, "`-multiply_by`", 1))
        .transpose()?;
    let edges = match a.val("-edges") {
        Some(v) => {
            let e = cx.uints(v, "`-edges`")?;
            if e.len() < 3 || e.len() % 2 == 0 || e.windows(2).any(|p| p[0] >= p[1]) {
                let m = "`-edges` needs an odd number of increasing edge numbers, at least three";
                return cx.fail(SDC0005, m, v.span());
            }
            Some(e)
        }
        None => None,
    };
    Ok(Cmd::CreateGeneratedClock {
        name,
        source,
        master,
        divide_by,
        multiply_by,
        edges,
        invert: a.has("-invert"),
        add: a.has("-add"),
        targets,
    })
}

fn set_clock_latency(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(
        cx,
        c,
        &[
            "-source", "-rise", "-fall", "-min", "-max", "-early", "-late",
        ],
        &[],
    )?;
    a.at_most(cx, 2)?;
    let value = {
        let v = a.need(cx, 0, "a latency value")?;
        cx.number(v, "the latency")?
    };
    let objects = {
        let v = a.need(cx, 1, "the pins or ports")?;
        cx.some_objects(v, "the object list")?
    };
    let clocks = match a.val("-clock") {
        Some(v) => cx.clock_objects(v, "`-clock`")?,
        None => Vec::new(),
    };
    Ok(Cmd::SetClockLatency {
        value,
        source: a.has("-source"),
        rf: a.rf(),
        mm: a.mm(),
        el: a.pick(
            "-early",
            "-late",
            EarlyLate::Early,
            EarlyLate::Late,
            EarlyLate::Both,
        ),
        clocks,
        objects,
    })
}

fn set_clock_transition(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-rise", "-fall", "-min", "-max"], &[])?;
    a.at_most(cx, 2)?;
    let value = {
        let v = a.need(cx, 0, "a transition value")?;
        cx.number(v, "the transition")?
    };
    let clocks = {
        let v = a.need(cx, 1, "the clocks")?;
        cx.clock_objects(v, "the clock list")?
    };
    Ok(Cmd::SetClockTransition {
        value,
        rf: a.rf(),
        mm: a.mm(),
        clocks,
    })
}

fn clock_sel(cx: &mut Cx<'_>, a: &Args<'_>, names: [&str; 3]) -> Res<Option<ClockSel>> {
    a.at_most_one(cx, &names)?;
    for (name, edge) in names
        .into_iter()
        .zip([RiseFall::Both, RiseFall::Rise, RiseFall::Fall])
    {
        if let Some(v) = a.val(name) {
            let clocks = cx.clock_objects(v, name)?;
            return Ok(Some(ClockSel { edge, clocks }));
        }
    }
    Ok(None)
}

fn set_clock_uncertainty(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-setup", "-hold"], &[])?;
    a.at_most(cx, 2)?;
    let value = {
        let v = a.need(cx, 0, "an uncertainty value")?;
        cx.number(v, "the uncertainty")?
    };
    let from = clock_sel(cx, &a, ["-from", "-rise_from", "-fall_from"])?;
    let to = clock_sel(cx, &a, ["-to", "-rise_to", "-fall_to"])?;
    let objects = match a.pos.get(1) {
        Some(v) => cx.some_objects(v, "the object list")?,
        None => Vec::new(),
    };
    match (&from, &to, objects.is_empty()) {
        (None, None, true) => {
            return cx.fail(
                SDC0010,
                "`set_clock_uncertainty` needs objects or `-from` and `-to`",
                c.at,
            );
        }
        (Some(_), None, _) | (None, Some(_), _) => {
            return cx.fail(
                SDC0010,
                "an inter-clock uncertainty needs `-from` and `-to`",
                c.at,
            );
        }
        (Some(_), Some(_), false) => {
            let m = "objects and `-from`/`-to` exclude each other";
            return cx.fail(SDC0011, m, a.pos[1].span());
        }
        (Some(_), Some(_), true) | (None, None, false) => {}
    }
    Ok(Cmd::SetClockUncertainty {
        value,
        sh: a.sh(),
        from,
        to,
        objects,
    })
}

fn set_clock_groups(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(
        cx,
        c,
        &[
            "-logically_exclusive",
            "-physically_exclusive",
            "-asynchronous",
            "-allow_paths",
        ],
        &["-group"],
    )?;
    a.at_most(cx, 0)?;
    let kinds = [
        "-asynchronous",
        "-logically_exclusive",
        "-physically_exclusive",
    ];
    a.at_most_one(cx, &kinds)?;
    let kind = if a.has("-asynchronous") {
        GroupKind::Asynchronous
    } else if a.has("-logically_exclusive") {
        GroupKind::LogicallyExclusive
    } else if a.has("-physically_exclusive") {
        GroupKind::PhysicallyExclusive
    } else {
        return cx.fail(
            SDC0010,
            "`set_clock_groups` needs one of `-asynchronous`, `-logically_exclusive` and `-physically_exclusive`",
            c.at,
        );
    };
    let mut groups = Vec::new();
    for g in a.all("-group") {
        groups.push(cx.clock_objects(g, "a clock group")?);
    }
    if groups.is_empty() {
        return cx.fail(
            SDC0010,
            "`set_clock_groups` needs at least one `-group`",
            c.at,
        );
    }
    Ok(Cmd::SetClockGroups {
        name: a.name(cx, "-name")?,
        kind,
        groups,
        allow_paths: a.has("-allow_paths"),
    })
}

fn io_delay(cx: &mut Cx<'_>, c: &Command, dir: IoDir) -> Res<Cmd> {
    let a = scan(
        cx,
        c,
        &[
            "-clock_fall",
            "-add_delay",
            "-min",
            "-max",
            "-rise",
            "-fall",
            "-source_latency_included",
            "-network_latency_included",
        ],
        &[],
    )?;
    a.at_most(cx, 2)?;
    let value = {
        let v = a.need(cx, 0, "a delay value")?;
        cx.number(v, "the delay")?
    };
    let reference_pin = match a.val("-reference_pin") {
        Some(v) => {
            for flag in ["-source_latency_included", "-network_latency_included"] {
                if a.has(flag) {
                    let m = format!("`-reference_pin` and `{flag}` cannot be used together");
                    return cx.fail(SDC0021, m, a.span(flag));
                }
            }
            Some(cx.one_object(v, "`-reference_pin`")?)
        }
        None => None,
    };
    let ports = {
        let v = a.need(cx, 1, "the ports")?;
        cx.some_objects(v, "the port list")?
    };
    // Until the timer defines I/O delays without a clock, a missing `-clock` is an error:
    // the delay would otherwise be left unchecked without a word.
    let Some(clock) = a.val("-clock") else {
        let m = format!("`{}` needs `-clock`", c.name.value);
        return cx.fail(SDC0010, m, c.at);
    };
    let clock = Some(cx.one_clock(clock, "`-clock`")?);
    Ok(Cmd::SetIoDelay {
        dir,
        value,
        clock,
        clock_fall: a.has("-clock_fall"),
        add_delay: a.has("-add_delay"),
        source_latency_included: a.has("-source_latency_included"),
        network_latency_included: a.has("-network_latency_included"),
        reference_pin,
        rf: a.rf(),
        mm: a.mm(),
        ports,
    })
}

fn set_load(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-min", "-max", "-pin_load", "-wire_load"], &[])?;
    a.at_most(cx, 2)?;
    a.exclude(cx, "-pin_load", "-wire_load")?;
    let first = a.need(cx, 0, "a capacitance")?;
    let lib_pin = match first {
        Value::Objects(o) => match o.value.as_slice() {
            [ObjSpec::Query(q)] if q.kind == QueryKind::LibPin => q.patterns.first().cloned(),
            _ => None,
        },
        Value::Str(_) => None,
    };
    let value = if lib_pin.is_some() {
        0.0
    } else {
        non_negative(cx, first, "the capacitance")?
    };
    let objects = {
        let v = a.need(cx, 1, "the ports or nets")?;
        cx.some_objects(v, "the object list")?
    };
    let kind = a.pick(
        "-pin_load",
        "-wire_load",
        LoadKind::Pin,
        LoadKind::Wire,
        LoadKind::Total,
    );
    if let Some(lib_pin) = lib_pin {
        return Ok(Cmd::SetLoadOf {
            lib_pin,
            mm: a.mm(),
            kind,
            objects,
        });
    }
    Ok(Cmd::SetLoad {
        value,
        mm: a.mm(),
        kind,
        objects,
    })
}

/// A finite number that is not negative.
fn non_negative(cx: &mut Cx<'_>, v: &Value, what: &str) -> Res<f64> {
    let x = cx.number(v, what)?;
    if x < 0.0 {
        return cx.fail(SDC0005, format!("{what} must not be negative"), v.span());
    }
    Ok(x)
}

fn set_driving_cell(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(
        cx,
        c,
        &["-rise", "-fall", "-min", "-max", "-no_design_rule"],
        &[],
    )?;
    a.at_most(cx, 1)?;
    let Some(l) = a.val("-lib_cell") else {
        return cx.fail(SDC0010, "`set_driving_cell` needs `-lib_cell`", c.at);
    };
    let lib_cell = cx.string(l, "`-lib_cell`")?;
    let ports = {
        let v = a.need(cx, 0, "the ports")?;
        cx.some_objects(v, "the port list")?
    };
    let rise = a
        .val("-input_transition_rise")
        .map(|v| non_negative(cx, v, "`-input_transition_rise`"))
        .transpose()?;
    let fall = a
        .val("-input_transition_fall")
        .map(|v| non_negative(cx, v, "`-input_transition_fall`"))
        .transpose()?;
    Ok(Cmd::SetDrivingCell {
        lib_cell,
        library: a.name(cx, "-library")?,
        pin: a.name(cx, "-pin")?,
        from_pin: a.name(cx, "-from_pin")?,
        rf: a.rf(),
        mm: a.mm(),
        input_transition_rise: rise,
        input_transition_fall: fall,
        ports,
    })
}

fn set_input_transition(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-rise", "-fall", "-min", "-max"], &[])?;
    a.at_most(cx, 2)?;
    let v = a.need(cx, 0, "a transition time")?;
    let value = non_negative(cx, v, "the transition time")?;
    let ports = {
        let v = a.need(cx, 1, "the ports")?;
        cx.some_objects(v, "the port list")?
    };
    Ok(Cmd::SetInputTransition {
        value,
        rf: a.rf(),
        mm: a.mm(),
        ports,
    })
}

/// The paths of `-clock_path` and `-data_path`: both or neither is every path.
fn path_class(a: &Args<'_>) -> PathClass {
    a.pick(
        "-clock_path",
        "-data_path",
        PathClass::Clock,
        PathClass::Data,
        PathClass::Both,
    )
}

/// The limit and the objects of a design rule command.
fn limit_and_objects(cx: &mut Cx<'_>, a: &Args<'_>, what: &str) -> Res<(f64, Vec<ObjSpec>)> {
    a.at_most(cx, 2)?;
    let value = {
        let v = a.need(cx, 0, what)?;
        non_negative(cx, v, what)?
    };
    let objects = {
        let v = a.need(cx, 1, "the designs, clocks, ports or pins")?;
        cx.some_objects(v, "the object list")?
    };
    Ok((value, objects))
}

fn set_max_transition(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-clock_path", "-data_path", "-rise", "-fall"], &[])?;
    let (value, objects) = limit_and_objects(cx, &a, "a transition time")?;
    Ok(Cmd::SetMaxTransition {
        value,
        rf: a.rf(),
        path: path_class(&a),
        objects,
    })
}

fn set_max_capacitance(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-clock_path", "-data_path"], &[])?;
    let (value, objects) = limit_and_objects(cx, &a, "a capacitance")?;
    Ok(Cmd::SetMaxCapacitance {
        value,
        path: path_class(&a),
        objects,
    })
}

fn set_max_fanout(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &[], &[])?;
    let (value, objects) = limit_and_objects(cx, &a, "a fanout")?;
    Ok(Cmd::SetMaxFanout { value, objects })
}

fn set_case_analysis(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &[], &[])?;
    a.at_most(cx, 2)?;
    let value = {
        let v = a.need(cx, 0, "the value")?;
        match cx.string(v, "the value of `set_case_analysis`")?.as_str() {
            "0" => false,
            "1" => true,
            _ => {
                return cx.fail(
                    SDC0020,
                    "the value of `set_case_analysis` must be 0 or 1; `rising` and `falling` \
                     are not supported",
                    v.span(),
                );
            }
        }
    };
    let objects = {
        let v = a.need(cx, 1, "the ports or pins")?;
        cx.some_objects(v, "the object list")?
    };
    Ok(Cmd::SetCaseAnalysis { value, objects })
}

fn set_ideal_network(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &["-no_propagate"], &[])?;
    a.at_most(cx, 1)?;
    let objects = {
        let v = a.need(cx, 0, "the ports, pins or nets")?;
        cx.some_objects(v, "the object list")?
    };
    Ok(Cmd::SetIdealNetwork {
        no_propagate: a.has("-no_propagate"),
        objects,
    })
}

fn set_sense(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    const SENSES: [&str; 3] = ["-positive", "-negative", "-stop_propagation"];
    let a = scan(
        cx,
        c,
        &["-positive", "-negative", "-stop_propagation", "-clock_leaf"],
        &[],
    )?;
    a.at_most(cx, 1)?;
    a.at_most_one(cx, &SENSES)?;
    let kind = if a.has("-positive") {
        SenseKind::Positive
    } else if a.has("-negative") {
        SenseKind::Negative
    } else if a.has("-stop_propagation") {
        SenseKind::Stop
    } else {
        let m = "`set_sense` needs one of `-positive`, `-negative` and `-stop_propagation`";
        return cx.fail(SDC0010, m, c.at);
    };
    let path = match a.val("-type") {
        None => PathClass::Both,
        Some(v) => match cx.string(v, "`-type`")?.as_str() {
            "clock" => PathClass::Clock,
            "data" => PathClass::Data,
            other => {
                let m = format!("`-type` takes `clock` or `data`, not `{other}`");
                return cx.fail(SDC0005, m, v.span());
            }
        },
    };
    let clocks = match a.val("-clocks") {
        Some(v) => cx.clock_objects(v, "the clock list")?,
        None => Vec::new(),
    };
    let pins = {
        let v = a.need(cx, 0, "the pins")?;
        cx.some_objects(v, "the pin list")?
    };
    Ok(Cmd::SetSense {
        kind,
        path,
        clocks,
        clock_leaf: a.has("-clock_leaf"),
        pins,
    })
}

fn set_disable_clock_gating_check(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &[], &[])?;
    a.at_most(cx, 1)?;
    let v = a.need(cx, 0, "the cells or pins")?;
    let objects = cx.some_objects(v, "the object list")?;
    Ok(Cmd::SetDisableClockGatingCheck { objects })
}

/// `set_dont_touch objects [true|false]`: the cells and nets, and whether they are marked (the
/// default) or unmarked.
fn set_dont_touch(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &[], &[])?;
    a.at_most(cx, 2)?;
    let objects = {
        let v = a.need(cx, 0, "the cells or nets")?;
        cx.some_objects(v, "the object list")?
    };
    let value = match a.pos.get(1) {
        None => true,
        Some(v) => match cx.string(v, "the value of `set_dont_touch`")?.as_str() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => {
                return cx.fail(
                    SDC0020,
                    "the value of `set_dont_touch` must be true, false, 1 or 0",
                    v.span(),
                );
            }
        },
    };
    Ok(Cmd::SetDontTouch { value, objects })
}

fn set_propagated_clock(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &[], &[])?;
    a.at_most(cx, 1)?;
    let v = a.need(cx, 0, "the clocks, ports or pins")?;
    let objects = cx.some_objects(v, "the object list")?;
    Ok(Cmd::SetPropagatedClock { objects })
}

/// The `-from`, `-through` and `-to` of an exception and the transition at its end point.
fn path_spec(cx: &mut Cx<'_>, a: &Args<'_>) -> Res<(RiseFall, PathSpec)> {
    a.at_most_one(cx, &["-to", "-rise_to", "-fall_to"])?;
    let list = |cx: &mut Cx<'_>, name: &str| -> Res<Vec<ObjSpec>> {
        match a.val(name) {
            Some(v) => cx.some_objects(v, name),
            None => Ok(Vec::new()),
        }
    };
    let from = list(cx, "-from")?;
    let mut through = Vec::new();
    let mut through_rf = Vec::new();
    for o in &a.opts {
        let rf = match o.name {
            "-through" => RiseFall::Both,
            "-rise_through" => RiseFall::Rise,
            "-fall_through" => RiseFall::Fall,
            _ => continue,
        };
        if let Some(v) = o.val {
            through.push(cx.some_objects(v, &format!("`{}`", o.name))?);
            through_rf.push(rf);
        }
    }
    let (rf, to) = if a.has("-rise_to") {
        (RiseFall::Rise, list(cx, "-rise_to")?)
    } else if a.has("-fall_to") {
        (RiseFall::Fall, list(cx, "-fall_to")?)
    } else {
        (RiseFall::Both, list(cx, "-to")?)
    };
    if from.is_empty() && to.is_empty() && through.is_empty() {
        let m = format!(
            "`{}` needs `-from`, `-through` or `-to`: without them it would apply to every path",
            a.cmd.name.value
        );
        return cx.fail(SDC0010, m, a.cmd.at);
    }
    Ok((
        rf,
        PathSpec {
            from,
            to,
            through,
            through_rf,
        },
    ))
}

fn set_false_path(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(
        cx,
        c,
        &["-setup", "-hold"],
        &["-through", "-rise_through", "-fall_through"],
    )?;
    a.at_most(cx, 0)?;
    let (rf, path) = path_spec(cx, &a)?;
    Ok(Cmd::SetFalsePath {
        sh: a.sh(),
        rf,
        path,
    })
}

fn set_multicycle_path(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(
        cx,
        c,
        &["-setup", "-hold", "-start", "-end"],
        &["-through", "-rise_through", "-fall_through"],
    )?;
    a.at_most(cx, 1)?;
    a.exclude(cx, "-start", "-end")?;
    let v = a.need(cx, 0, "a number of cycles")?;
    let multiplier = cx.uint(v, "the number of cycles", 0)?;
    let (rf, path) = path_spec(cx, &a)?;
    let sh = (a.has("-setup") || a.has("-hold")).then(|| a.sh());
    let reference = a.pick(
        "-start",
        "-end",
        Some(StartEnd::Start),
        Some(StartEnd::End),
        None,
    );
    Ok(Cmd::SetMulticyclePath {
        multiplier,
        sh,
        rf,
        reference,
        path,
    })
}

fn set_max_delay(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &[], &["-through", "-rise_through", "-fall_through"])?;
    a.at_most(cx, 1)?;
    let value = {
        let v = a.need(cx, 0, "a delay value")?;
        cx.number(v, "the delay")?
    };
    let (rf, path) = path_spec(cx, &a)?;
    Ok(Cmd::SetMaxDelay { value, rf, path })
}

/// The unit of `-time`, `-capacitance` and the like: an optional multiplier, then a name
/// that ends in the base unit.
fn unit(cx: &mut Cx<'_>, a: &Args<'_>, opt: &str, base: &str) -> Res<Option<Unit>> {
    let Some(v) = a.val(opt) else {
        return Ok(None);
    };
    let Value::Str(s) = v else {
        return cx.fail(
            SDC0005,
            format!("`{opt}` needs a unit such as `1ns`"),
            v.span(),
        );
    };
    let t = s.value.trim();
    let b = t.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let exp = matches!(b[i], b'e' | b'E')
            && i > 0
            && (b.get(i + 1).is_some_and(u8::is_ascii_digit)
                || (matches!(b.get(i + 1), Some(b'+' | b'-'))
                    && b.get(i + 2).is_some_and(u8::is_ascii_digit)));
        if b[i].is_ascii_digit() || matches!(b[i], b'.' | b'+' | b'-') || exp {
            i += 1;
        } else {
            break;
        }
    }
    let (num, name) = t.split_at(i);
    let multiplier = if num.is_empty() {
        1.0
    } else if let Some(n) = Num::parse(num) {
        n.value
    } else {
        return cx.fail(
            SDC0005,
            format!("`{opt}` has a bad multiplier `{num}`"),
            s.span,
        );
    };
    if multiplier <= 0.0 {
        return cx.fail(
            SDC0005,
            format!("`{opt}` needs a multiplier above zero"),
            s.span,
        );
    }
    // SDC 2.2 (p15) names the units but not their spelling; the prefix list and `Ohm` follow common practice.
    let ok = name
        .strip_suffix(base)
        .is_some_and(|p| ["", "f", "p", "n", "u", "m", "k", "M", "G"].contains(&p));
    if !ok {
        let m = format!(
            "`{opt}` needs a unit that is a prefix (f, p, n, u, m, k, M or G) and `{base}`"
        );
        return cx.fail(SDC0005, m, s.span);
    }
    Ok(Some(Unit {
        multiplier,
        unit: name.to_owned(),
    }))
}

fn set_units(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    let a = scan(cx, c, &[], &[])?;
    a.at_most(cx, 0)?;
    if a.opts.is_empty() {
        return cx.fail(SDC0010, "`set_units` needs at least one unit option", c.at);
    }
    Ok(Cmd::SetUnits {
        time: unit(cx, &a, "-time", "s")?,
        capacitance: unit(cx, &a, "-capacitance", "F")?,
        resistance: unit(cx, &a, "-resistance", "Ohm")?,
        voltage: unit(cx, &a, "-voltage", "V")?,
        current: unit(cx, &a, "-current", "A")?,
        power: unit(cx, &a, "-power", "W")?,
    })
}

fn current_design(cx: &mut Cx<'_>, c: &Command) -> Res<Cmd> {
    if !cx.scope.instance.is_root() {
        let m = format!(
            "`current_design` cannot be read below the top: the current instance is `{}`; \
             return to the top with `current_instance` first",
            cx.scope.short()
        );
        return cx.fail(SDC0016, m, c.name.span);
    }
    let a = scan(cx, c, &[], &[])?;
    a.at_most(cx, 1)?;
    let name = {
        let v = a.need(cx, 0, "a design name")?;
        cx.string(v, "the design name")?
    };
    Ok(Cmd::CurrentDesign { name })
}
