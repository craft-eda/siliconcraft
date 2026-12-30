//! What the check found, for the verdict and for a reader.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_equiv_aig::Lit;
use sc_equiv_aig::aig::Node;
use sc_equiv_cert::cones::file::Certificate;
use sc_equiv_model::miter::BadKind;
use sc_equiv_model::step::Step;

use super::cover::Shows;
use super::hunt::Hunt;
use super::points::{self, Answer, Point, Replay, Values, What};
use super::{Asked, Run, Stopped, exact, view};
use crate::codes::EQV0036;

/// The failures that are replayed on the graph of the step.
const REPLAYS: usize = 64;

/// The note of a claim that rests on a chosen value.
const CHOSEN: &str = "with chosen values of undefined bits";

/// The names at 1 that a failure lists.
const SHOWN: usize = 64;

/// The values of a fact that its row lists.
const VALUES: usize = 16;

/// How a point ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Status {
    /// Proved, and nothing it rests on is open.
    Holds,
    /// Proved, but a point it rests on is open.
    Lost,
    /// Fails in a state that may be out of reach.
    Fails,
    /// The budget was used.
    Open,
    /// Proved for a step, but the map does not hold in or after the reset phase.
    Base,
    /// Proved for a step, and a limit stopped the run before anything else was checked.
    Step,
}

impl Status {
    pub(crate) const ALL: [Status; 5] =
        [Self::Holds, Self::Lost, Self::Fails, Self::Open, Self::Base];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Holds => "holds",
            Self::Lost => "lost",
            Self::Fails => "fails",
            Self::Open => "open",
            Self::Base => "base",
            Self::Step => "step",
        }
    }
}

/// One row of the report.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    /// `register`, `flop`, or the kind of the compared bit.
    pub(crate) kind: &'static str,
    pub(crate) name: String,
    pub(crate) status: Status,
    /// Whether the claim is not proved and reads no other register bit whose claim is not proved:
    /// the place to look first.
    pub(crate) first: bool,
    /// What stands for the register bit, and where that comes from.
    pub(crate) entry: String,
    /// The variables at 1 in a state that shows a failure, or that the claim rests on a chosen value.
    pub(crate) note: String,
    /// Whether the claim is proved for the chosen values of the undefined bits only.
    pub(crate) chosen: bool,
}

/// Whether a run from reset defines a compared bit of gold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Defined {
    /// A run that was replayed does.
    Somewhere,
    /// Proved: none does.
    Never,
    /// Not decided.
    Unknown,
}

/// The result of the check.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outcome {
    /// For each compared bit of the step whether it is proved and rests on nothing open.
    pub(crate) proved: Vec<bool>,
    /// For each compared bit whether a run from reset defines it.
    pub(crate) defined: Vec<Defined>,
    /// For each compared bit the samples from reset in which it is undefined, and all samples.
    pub(crate) undefined: Vec<(u64, u64)>,
    /// For each gold register bit whether its entry holds: its claim is proved and rests on nothing
    /// open.
    pub(super) held: Vec<bool>,
    /// The flops of the netlist whose entry holds, by variable, for the tests.
    pub(super) flops_held: Vec<u32>,
    /// The facts of the map that hold, by position, for the tests.
    pub(super) facts_held: Vec<usize>,
    /// One row for each point.
    pub(crate) rows: Vec<Row>,
    /// A defect of this check that was found before a claim counted. Nothing is proved with one.
    pub(crate) refused: Option<Diagnostic>,
    /// The failures that the graph of the step does not show: a defect of this check.
    pub(crate) unconfirmed: Vec<String>,
    /// What stands for each gold register bit, for the tests.
    pub(crate) entries: Vec<Option<Lit>>,
    /// The lines of the record and the names that are wrong and that the map leaves out.
    pub(crate) left_out: Vec<String>,
    /// The gold register bits without an entry that a cone reads.
    pub(crate) free: Vec<String>,
    pub(crate) counts: Vec<(String, u64)>,
    /// The runs from reset behind `defined`.
    pub(crate) shows: Shows,
    /// What the checker has to repeat.
    pub(crate) certificate: Certificate,
    /// With several clocks the edges of each after which the map holds, and the number of register bits,
    /// flops and facts that do not hold after any number of edges.
    pub(crate) needs: Vec<u32>,
    pub(crate) never: u64,
    /// What the search from reset found, when a claim fails.
    pub(crate) hunt: Hunt,
    /// Whether that search is one on the miter ([`super::made::search`]), which the caller has.
    pub(crate) on_miter: bool,
    /// The mismatch to look at first, in words.
    pub(crate) look: Option<String>,
}

impl Outcome {
    /// The result of a run that found a defect of its own.
    pub(super) fn refused(step: &Step, why: Diagnostic) -> Outcome {
        Outcome {
            proved: vec![false; step.compares.len()],
            defined: vec![Defined::Unknown; step.compares.len()],
            undefined: vec![(0, 0); step.compares.len()],
            refused: Some(why),
            ..Outcome::default()
        }
    }

    /// The end of a run that was stopped after the claims were decided.
    pub(super) fn stopped(self, why: Diagnostic) -> Stopped {
        let rows = self.rows;
        Stopped { why, rows }
    }

    /// Whether some point is not proved: a difference may be there.
    pub(crate) fn may_differ(&self) -> bool {
        self.causes().next().is_some()
    }

    /// The rows that explain what is not proved: the points that failed or are open themselves.
    pub(crate) fn causes(&self) -> impl Iterator<Item = &Row> {
        causes(&self.rows)
    }

    /// Adds the number of the points of each status to the counts.
    pub(super) fn count_rows(&mut self) {
        for s in Status::ALL {
            let n = self.rows.iter().filter(|r| r.status == s).count() as u64;
            self.counts.push((format!("points-{}", s.as_str()), n));
        }
        let n = self.rows.iter().filter(|r| r.chosen).count() as u64;
        self.counts.push(("points-chosen".to_owned(), n));
        let n = self.causes().filter(|r| r.first).count() as u64;
        self.counts.push(("points-look-first".to_owned(), n));
    }

    /// The table of the points.
    pub(crate) fn table(&self) -> String {
        table(&self.rows)
    }
}

/// The rows that explain what is not proved: the points that failed or are open themselves.
pub(crate) fn causes(rows: &[Row]) -> impl Iterator<Item = &Row> {
    let is_one = |s| !matches!(s, Status::Holds | Status::Lost | Status::Step);
    rows.iter().filter(move |r| is_one(r.status))
}

/// The table of the points.
pub(crate) fn table(rows: &[Row]) -> String {
    let mut out = String::from("kind\tname\tstatus\tfirst\tentry\tnote\n");
    for r in rows {
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}",
            r.kind,
            r.name,
            r.status.as_str(),
            if r.first { "first" } else { "" },
            r.entry,
            r.note
        );
    }
    out
}

/// The name of variable `v` of the step.
pub(super) fn name_of(step: &Step, v: u32) -> String {
    match step.aig.node(v) {
        Some(Node::Latch(id)) => {
            if let Some((side, n)) = step.names.get(id) {
                return format!("{}.{n}", side.as_str());
            }
            let side = if v <= step.gold_end { "gold" } else { "impl" };
            let n = step.aig.latch(id).map_or("", |l| l.name.as_str());
            format!("{side}.{n}")
        }
        Some(Node::Input(k)) => {
            let n = step.aig.inputs().nth(k).map_or("", |(n, _)| n);
            format!("in.{n}")
        }
        _ => format!("v{v}"),
    }
}

fn literal_name(step: &Step, l: Lit) -> String {
    if l.is_const() {
        return u8::from(l == Lit::TRUE).to_string();
    }
    let n = name_of(step, l.var());
    if l.is_negated() { format!("!{n}") } else { n }
}

/// What each point is by itself: the answer, and the base for one that holds.
pub(super) fn own_status(end: &Asked) -> Vec<Status> {
    let registers: BTreeSet<usize> = end.base.registers.iter().copied().collect();
    let pins: BTreeSet<usize> = end.base.pins.iter().copied().collect();
    let flops: BTreeSet<u32> = end.base.flops.iter().copied().collect();
    end.points
        .list
        .iter()
        .zip(&end.answers)
        .map(|(p, a)| {
            let in_base = match p.what {
                What::Register(k) => registers.contains(&k),
                What::Compare(k) => pins.contains(&k),
                What::Flop(v) => flops.contains(&v),
                What::Fact(k) => end.base.facts.contains(&k),
            };
            match a {
                Answer::Holds | Answer::Chosen if in_base => Status::Base,
                Answer::Holds | Answer::Chosen => Status::Holds,
                Answer::Fails(_) => Status::Fails,
                Answer::Open => Status::Open,
            }
        })
        .collect()
}

/// The kind, the name and the entry of a point.
fn describe(run: &Run<'_>, what: What) -> (&'static str, String, String) {
    let step = run.step;
    match what {
        What::Compare(k) => {
            let c = &step.compares[k];
            let kind = match c.kind {
                BadKind::Output => "output",
                BadKind::TristateEnable => "enable",
                BadKind::CellInput => "pin",
                BadKind::MadeClock => "clock",
            };
            (kind, c.bit.clone(), String::new())
        }
        What::Register(k) => {
            let entry = run.map.entry(k).map_or_else(String::new, |e| {
                format!("{} ({})", literal_name(step, e.to), e.source.as_str())
            });
            ("register", name_of(step, step.gold[k].latch.var()), entry)
        }
        What::Flop(v) => {
            let entry = run.map.flop(v).map_or_else(String::new, |e| {
                format!("{} ({})", literal_name(step, e.to), e.source.as_str())
            });
            ("flop", name_of(step, v), entry)
        }
        What::Fact(k) => {
            let held = &run.map.facts()[k];
            // The highest bit first, as a number is written.
            let flops = held.fact.flops.iter().rev().map(|v| name_of(step, *v));
            let bit = |b: &Option<bool>| b.map_or('-', |b| if b { '1' } else { '0' });
            let values = held.fact.values.iter();
            let values = values.map(|v| v.iter().rev().map(bit).collect::<String>());
            let mut values: Vec<String> = values.collect();
            values.sort_unstable();
            let more = values.len().saturating_sub(VALUES);
            values.truncate(VALUES);
            let flops: Vec<String> = flops.collect();
            let mut entry = format!("{}: {}", flops.join(" "), values.join(" "));
            if more > 0 {
                let _ = write!(entry, " and {more} more");
            }
            ("fact", held.source.clone(), entry)
        }
    }
}

/// The register bits of a set that a signal reads, by variable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reads {
    None,
    One(u32),
    Several,
}

/// Joins the [`Reads`] of the operands of each gate.
struct Join;

impl view::Logic for Join {
    type V = Reads;
    fn constant(&mut self, _: bool) -> Reads {
        Reads::None
    }
    fn not(&self, v: &Reads) -> Reads {
        *v
    }
    fn and(&mut self, a: &Reads, b: &Reads) -> Reads {
        match (*a, *b) {
            (Reads::None, x) | (x, Reads::None) => x,
            (Reads::One(x), Reads::One(y)) if x == y => Reads::One(x),
            _ => Reads::Several,
        }
    }
}

/// The points that are not proved and read no other register bit whose own point is not proved.
/// One pass over the graph.
pub(super) fn look_first(run: &Run<'_>, list: &[Point], own: &[Status]) -> Vec<bool> {
    let step = run.step;
    let open = |i: &usize| !matches!(own[*i], Status::Holds | Status::Step);
    // An open fact is dropped, so none is a reason.
    let own_var = |w: What| match w {
        What::Register(k) => Some(step.gold[k].latch.var()),
        What::Flop(v) => Some(v),
        What::Compare(_) | What::Fact(_) => None,
    };
    let mut bad = vec![false; step.aig.num_vars() as usize + 1];
    for v in (0..list.len())
        .filter(open)
        .filter_map(|i| own_var(list[i].what))
    {
        bad[v as usize] = true;
    }
    let roots = (0..list.len())
        .filter(open)
        .flat_map(|i| list[i].roots(&run.map));
    let live = view::reached(step, roots);
    let reads = view::run(step, &live, &mut Join, &mut |_, v| {
        if bad[v as usize] {
            Reads::One(v)
        } else {
            Reads::None
        }
    });
    let of = |p: &Point| {
        let of = p.roots(&run.map).map(|l| view::get(&Join, &reads, l));
        of.fold(Reads::None, |a, b| view::Logic::and(&mut Join, &a, &b))
    };
    (0..list.len())
        .map(|i| {
            open(&i)
                && match of(&list[i]) {
                    Reads::None => true,
                    Reads::One(v) => own_var(list[i].what) == Some(v),
                    Reads::Several => false,
                }
        })
        .collect()
}

/// What a claim is in a run that a limit stopped. `rest` is the answer for a step without the edge of the one
/// clock, when it was asked: the claim is about both kinds of step.
fn status_so_far(edge: &Answer, rest: Option<&Answer>) -> Status {
    let worst = rest.filter(|r| edge.is_proved() && !r.is_proved());
    match worst.unwrap_or(edge) {
        Answer::Holds | Answer::Chosen => Status::Step,
        Answer::Fails(_) => Status::Fails,
        Answer::Open => Status::Open,
    }
}

/// The rows of a run that a limit stopped: what each point of the present map is by the answers so far.
/// Nothing is proved by them.
pub(super) fn so_far(run: &Run<'_>) -> Vec<Row> {
    let points = points::collect(run.step, &run.map);
    let own = run.answers(&points);
    let rest = |p: &Point| run.rested.get(&super::slot(p.what)).map(|r| &r.0);
    let own: Vec<Status> = { points.list.iter().zip(&own) }
        .map(|(p, a)| status_so_far(a, rest(p)))
        .collect();
    let first = look_first(run, &points.list, &own);
    let rows = points.list.iter().zip(own).zip(first);
    rows.map(|((p, status), first)| {
        let (kind, name, entry) = describe(run, p.what);
        Row {
            kind,
            name,
            status,
            first,
            entry,
            note: String::new(),
            chosen: false,
        }
    })
    .collect()
}

/// The result of a run that ended with `end`.
pub(super) fn make(run: &Run<'_>, end: &Asked) -> Outcome {
    let step = run.step;
    let list = &end.points.list;
    let own = own_status(end);
    let open: Vec<usize> = (0..own.len())
        .filter(|k| own[*k] != Status::Holds)
        .collect();
    let walk = exact::Walk::new(step, &run.map, list);
    let first = look_first(run, list, &own);
    let mut gone = walk.lost(&open);
    if !end.base.pins.is_empty() {
        // The outputs of a cell are not one value for both sides: no point says anything.
        gone.fill(true);
    }

    let mut out = Outcome {
        proved: vec![false; step.compares.len()],
        held: vec![false; step.gold.len()],
        needs: end.base.needs.clone(),
        never: end.base.never,
        defined: vec![Defined::Unknown; step.compares.len()],
        undefined: vec![(0, 0); step.compares.len()],
        free: end
            .points
            .free
            .iter()
            .map(|k| name_of(step, step.gold[*k].latch.var()))
            .collect(),
        ..Outcome::default()
    };
    out.entries = (0..step.gold.len())
        .map(|k| run.map.entry(k).map(|e| e.to))
        .collect();
    let mut replays = 0;
    let mut leaks = Vec::new();
    for (i, (p, a)) in list.iter().zip(&end.answers).enumerate() {
        let status = match own[i] {
            Status::Holds if gone[i] => Status::Lost,
            s => s,
        };
        match p.what {
            What::Compare(k) => out.proved[k] = status == Status::Holds,
            What::Register(k) => out.held[k] = status == Status::Holds,
            What::Flop(v) if status == Status::Holds => out.flops_held.push(v),
            What::Fact(k) if status == Status::Holds => out.facts_held.push(k),
            What::Flop(_) | What::Fact(_) => {}
        }
        let (kind, name, entry) = describe(run, p.what);
        let mut note = String::new();
        if let Answer::Fails(Some(values)) = a
            && replays < REPLAYS
        {
            replays += 1;
            match points::replay(step, &run.map, p, values) {
                Replay::Fails => note = failure(run, p, values),
                Replay::Holds => out.unconfirmed.push(name.clone()),
                Replay::Leaks => leaks.push(name.clone()),
            }
        }
        let chosen = *a == Answer::Chosen;
        if chosen {
            CHOSEN.clone_into(&mut note);
        }
        out.rows.push(Row {
            kind,
            name,
            status,
            first: first[i],
            entry,
            note,
            chosen,
        });
    }
    leaks.extend(end.leaks.iter().map(|p| describe(run, p.what).1));
    if !leaks.is_empty() {
        let why = Diagnostic::new(
            EQV0036,
            format!(
                "defined bits change with the value of an undefined bit: {}",
                first_names(leaks.iter().map(String::as_str))
            ),
        );
        return Outcome::refused(step, why);
    }
    out
}

/// The variables at 1 among those that the point reads.
fn at_one(run: &Run<'_>, p: &Point, values: &Values) -> Vec<u32> {
    let live = view::reached(run.step, p.roots(&run.map));
    let mut read = vec![false; live.len()];
    for v in (1..live.len()).filter(|v| live[*v]) {
        let var = u32::try_from(v).unwrap_or(u32::MAX);
        let at = run.map.stands_for(var).map_or(v, |l| l.var() as usize);
        read[at] = true;
    }
    values
        .iter()
        .filter(|(v, x)| *x && read[*v as usize])
        .map(|(v, _)| v)
        .collect()
}

/// The variables at 1 as evidence of a failure.
fn failure(run: &Run<'_>, p: &Point, values: &Values) -> String {
    let on = at_one(run, p, values);
    let n = on.len();
    let names: Vec<String> = on
        .iter()
        .take(SHOWN)
        .map(|v| name_of(run.step, *v))
        .collect();
    let mut out = format!("at 1: {}", names.join(" "));
    if n > SHOWN {
        let _ = write!(out, " and {} more", n - SHOWN);
    }
    out
}

/// The registers and inputs with a value that a message lists.
const LISTED: usize = 16;

/// A bit with a higher index is listed by its name.
const WORD_BITS: usize = 1024;

/// The bits `on` as the values of their registers and inputs, all other bits 0: `q = 1`, `a = 'h3c`.
fn words(on: impl Iterator<Item = String>) -> Vec<String> {
    let mut of: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for name in on {
        let bit = name.strip_suffix(']').and_then(|n| n.rsplit_once('['));
        let bit = bit.and_then(|(n, k)| Some((n.to_owned(), k.parse().ok()?)));
        let bit = bit.filter(|(_, k)| *k < WORD_BITS);
        match bit {
            Some((n, k)) => of.entry(n).or_default().push(k),
            None => _ = of.entry(name).or_default(),
        }
    }
    let word = |(name, bits): (String, Vec<usize>)| {
        let Some(high) = bits.iter().max() else {
            return format!("`{name}` = 1");
        };
        let mut digits = vec![0u32; high / 4 + 1];
        for k in &bits {
            digits[k / 4] |= 1 << (k % 4);
        }
        let digits = digits.iter().rev().filter_map(|d| char::from_digit(*d, 16));
        format!("`{name}` = 'h{}", digits.collect::<String>())
    };
    of.into_iter().map(word).collect()
}

/// The mismatch to look at first: a claim that fails, with the state and the inputs that show it.
/// A register bit that a run from reset made wrong comes first, then a claim that reads no other
/// register bit with an open claim. Without a claim that fails it is one that is open.
pub(super) fn look(run: &Run<'_>, end: &Asked, out: &Outcome) -> Option<String> {
    let step = run.step;
    let list = &end.points.list;
    let split = out.hunt.split.as_ref();
    let any_run = !out.hunt.trails.is_empty();
    let reached = split.map(|s| {
        format!(
            "a run of {} steps from reset makes `{}` differ from the netlist, and no compared bit \
             was seen to show it",
            s.steps,
            name_of(step, step.gold[s.gold].latch.var())
        )
    });
    // A claim about flops is about the netlist alone: no mismatch of the two sides.
    let of_both = |i: &usize| !matches!(list[*i].what, What::Flop(_) | What::Fact(_));
    let shown = |i: &usize| matches!(end.answers[*i], Answer::Fails(Some(_))) && of_both(i);
    let fails = || (0..list.len()).filter(shown);
    let of_split = |i: &usize| split.is_some_and(|s| list[*i].what == What::Register(s.gold));
    let i = fails()
        .find(of_split)
        .or_else(|| fails().find(|i| out.rows[*i].first))
        .or_else(|| fails().next());
    let subject = |i: usize| {
        let (_, name, entry) = describe(run, list[i].what);
        match list[i].what {
            What::Register(_) => format!("the next value of the register bit `{name}` (`{entry}`)"),
            What::Compare(_) | What::Flop(_) | What::Fact(_) => format!("the value of `{name}`"),
        }
    };
    let why = reached.unwrap_or_else(|| {
        if any_run {
            "runs from reset end in a mismatch, but only for one start of a register without a \
             reset or one reading of an undefined value that a register stores"
                .to_owned()
        } else {
            format!(
                "no run from reset was found that gets there ({} were tried), so this state may be \
                 out of reach",
                out.hunt.runs
            )
        }
    });
    let Some((i, Answer::Fails(Some(values)))) = i.map(|i| (i, &end.answers[i])) else {
        let open = |i: &usize| end.answers[*i] == Answer::Open && of_both(i);
        let open = || (0..list.len()).filter(open);
        let i = open()
            .find(|i| out.rows[*i].first)
            .or_else(|| open().next());
        // The base or a failure without its values: the run from reset is all there is to say.
        let Some(i) = i else {
            return (split.is_some() || any_run).then_some(why);
        };
        let runs = if split.is_some() || any_run {
            why
        } else {
            format!("{} runs from reset show no difference", out.hunt.runs)
        };
        return Some(format!(
            "nothing decides whether {} is the same in gold and in the netlist: the claim used its \
             budget, and {runs}",
            subject(i),
        ));
    };
    let [gold, _, imp] = points::values(step, &run.map, &list[i], values, true).map(u8::from);
    let on = at_one(run, &list[i], values);
    let mut names = words(on.iter().map(|v| name_of(step, *v)));
    if names.len() > LISTED {
        let more = names.split_off(LISTED).len();
        names.push(format!("{more} more"));
    }
    if names.is_empty() {
        names.push("none".to_owned());
    }
    Some(format!(
        "{} is {gold} in gold and {imp} in the netlist when these of the registers and inputs that it \
         reads have these values and all others are 0: {}; {why}",
        subject(i),
        names.join(", "),
    ))
}

/// The names of the first of `list`, and how many more there are.
pub(crate) fn first_names<'a>(list: impl Iterator<Item = &'a str>) -> String {
    const MAX: usize = 8;
    let all: Vec<&str> = list.collect();
    let mut out = all[..all.len().min(MAX)].join(", ");
    if all.len() > MAX {
        let _ = write!(out, " and {} more", all.len() - MAX);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Answer, Status, status_so_far, words};

    #[test]
    fn bits_are_joined_to_words_below_a_limit() {
        let of = |names: &[&str]| words(names.iter().map(|n| (*n).to_owned()));
        assert_eq!(of(&["a[0]", "a[5]", "q"]), ["`a` = 'h21", "`q` = 1"]);
        assert_eq!(of(&["m[3][4]"]), ["`m[3]` = 'h10"]);
        assert_eq!(of(&["r[99999999999999]"]), ["`r[99999999999999]` = 1"]);
        assert_eq!(of(&["r[4294967295]"]), ["`r[4294967295]` = 1"]);
    }

    /// A claim that is proved for a step with the clock edge is no more than the answer without it.
    #[test]
    fn a_stopped_claim_has_the_answer_of_both_halves() {
        let [holds, open, fails] = [Answer::Holds, Answer::Open, Answer::Fails(None)];
        assert_eq!(status_so_far(&holds, None), Status::Step);
        assert_eq!(status_so_far(&Answer::Chosen, Some(&holds)), Status::Step);
        assert_eq!(status_so_far(&holds, Some(&open)), Status::Open);
        assert_eq!(status_so_far(&holds, Some(&fails)), Status::Fails);
        assert_eq!(status_so_far(&fails, Some(&open)), Status::Fails);
    }
}
