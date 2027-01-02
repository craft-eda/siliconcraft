//! Traces in the AIGER witness format and their evaluation on a graph.
//!
//! A witness file is: the line `1`, a line of the violated properties (`b0 b3`), the initial
//! value of every latch as `0` and `1` characters, one line of input values per step, and a
//! line with a dot. The evaluation is two-valued; a trace gives every free value, so there is
//! nothing to guess. A line that holds an `x` (a value that does not matter) is refused: the
//! checker needs a full trace.
//!
//! Lines that start with `c` before the first line are comments, as in the simulator of the
//! format authors. After the final dot only white space is accepted.

use std::fmt;
use std::io::{self, Write};

use crate::aig::{Aig, AigError, Init, Lit, Node};

/// A trace: the value of every latch before step 0, and the value of every input in each step.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Trace {
    /// One value per latch, in creation order. Only the free latches use it; a latch with a
    /// reset value starts at that value.
    pub init: Vec<bool>,
    /// One vector of input values per step, in creation order of the inputs.
    pub steps: Vec<Vec<bool>>,
}

/// A violation of the witness format, with the 1-based line.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TraceFormatError {
    /// The text has no first line.
    Empty,
    /// The first line is not `1`: the text is not a witness of a reachable bad state.
    NotAWitness {
        /// The line, trimmed.
        found: String,
    },
    /// The second line is not a list of `b<number>` tokens.
    BadPropertyLine {
        /// The line number.
        line: usize,
        /// The token that is not `b<number>`, or empty when the line is missing.
        token: String,
    },
    /// A value line holds a character other than `0` and `1`.
    BadValue {
        /// The line number.
        line: usize,
        /// The character.
        found: char,
    },
    /// An input line has another width than the first one.
    WidthMismatch {
        /// The line number.
        line: usize,
        /// The width of the first input line.
        expected: usize,
        /// The width of this line.
        found: usize,
    },
    /// The final line `.` is missing.
    MissingTerminator,
    /// A line that holds more than white space follows the final dot.
    TrailingText {
        /// The line number.
        line: usize,
    },
}

impl fmt::Display for TraceFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TraceFormatError::Empty => write!(f, "the witness is empty"),
            TraceFormatError::NotAWitness { found } => {
                write!(f, "line 1 is {found:?}, a witness starts with 1")
            }
            TraceFormatError::BadPropertyLine { line, token } => {
                write!(
                    f,
                    "line {line}: expected a list of b<number> tokens, found {token:?}"
                )
            }
            TraceFormatError::BadValue { line, found } => {
                write!(f, "line {line}: the value {found:?} is not 0 or 1")
            }
            TraceFormatError::WidthMismatch {
                line,
                expected,
                found,
            } => write!(
                f,
                "line {line}: {found} input values, the first step has {expected}"
            ),
            TraceFormatError::MissingTerminator => write!(f, "the final line . is missing"),
            TraceFormatError::TrailingText { line } => {
                write!(f, "line {line}: text after the final line .")
            }
        }
    }
}

impl std::error::Error for TraceFormatError {}

/// The properties a witness names, and its trace.
pub type Witness = (Vec<usize>, Trace);

/// Reads a witness and returns its trace. See [`read_witness`] for the violated properties.
///
/// # Errors
///
/// Returns the first violation of the format.
pub fn read_trace(text: &str) -> Result<Trace, TraceFormatError> {
    read_witness(text).map(|(_, t)| t)
}

/// Reads a witness: the violated bad properties (by index) and the trace.
///
/// # Errors
///
/// Returns the first violation of the format.
pub fn read_witness(text: &str) -> Result<Witness, TraceFormatError> {
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim_end()))
        .skip_while(|(_, l)| l.starts_with('c'));
    let (_, first) = lines.next().ok_or(TraceFormatError::Empty)?;
    if first != "1" {
        return Err(TraceFormatError::NotAWitness {
            found: first.to_owned(),
        });
    }
    let (pline, props) = lines.next().unwrap_or((2, ""));
    let mut bads = Vec::new();
    for token in props.split_whitespace() {
        let index = token
            .strip_prefix('b')
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| TraceFormatError::BadPropertyLine {
                line: pline,
                token: token.to_owned(),
            })?;
        bads.push(index);
    }
    if bads.is_empty() {
        return Err(TraceFormatError::BadPropertyLine {
            line: pline,
            token: String::new(),
        });
    }
    let (iline, init) = lines.next().ok_or(TraceFormatError::MissingTerminator)?;
    let init = values(iline, init)?;
    let mut steps: Vec<Vec<bool>> = Vec::new();
    loop {
        let (n, l) = lines.next().ok_or(TraceFormatError::MissingTerminator)?;
        if l == "." {
            break;
        }
        let v = values(n, l)?;
        if let Some(first) = steps.first()
            && first.len() != v.len()
        {
            return Err(TraceFormatError::WidthMismatch {
                line: n,
                expected: first.len(),
                found: v.len(),
            });
        }
        steps.push(v);
    }
    if let Some((n, _)) = lines.find(|(_, l)| !l.trim().is_empty()) {
        return Err(TraceFormatError::TrailingText { line: n });
    }
    Ok((bads, Trace { init, steps }))
}

fn values(line: usize, text: &str) -> Result<Vec<bool>, TraceFormatError> {
    text.chars()
        .map(|c| match c {
            '0' => Ok(false),
            '1' => Ok(true),
            found => Err(TraceFormatError::BadValue { line, found }),
        })
        .collect()
}

fn bit_line(values: &[bool]) -> String {
    values.iter().map(|&b| if b { '1' } else { '0' }).collect()
}

/// Writes a witness: the violated bad properties `bads` (by index) and the trace.
///
/// # Errors
///
/// Returns the error of `w`.
pub fn write_trace(trace: &Trace, bads: &[usize], mut w: impl Write) -> io::Result<()> {
    let props: Vec<String> = bads.iter().map(|b| format!("b{b}")).collect();
    writeln!(w, "1")?;
    writeln!(w, "{}", props.join(" "))?;
    writeln!(w, "{}", bit_line(&trace.init))?;
    for step in &trace.steps {
        writeln!(w, "{}", bit_line(step))?;
    }
    writeln!(w, ".")
}

/// A trace that does not fit a graph.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ShapeError {
    /// `init` has not one value per latch.
    InitWidth {
        /// Number of latches.
        expected: usize,
        /// Number of values.
        found: usize,
    },
    /// A step has not one value per input.
    StepWidth {
        /// The step.
        step: usize,
        /// Number of inputs.
        expected: usize,
        /// Number of values.
        found: usize,
    },
    /// `init` gives a latch with a reset value another value than its reset.
    InitContradictsReset {
        /// The latch, in creation order.
        latch: usize,
        /// The reset value of the latch.
        reset: bool,
    },
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShapeError::InitWidth { expected, found } => {
                write!(
                    f,
                    "the trace has {found} latch values, the graph {expected} latches"
                )
            }
            ShapeError::StepWidth {
                step,
                expected,
                found,
            } => write!(
                f,
                "step {step} has {found} input values, the graph {expected} inputs"
            ),
            ShapeError::InitContradictsReset { latch, reset } => write!(
                f,
                "latch {latch} resets to {}, the trace starts it at {}",
                u8::from(*reset),
                u8::from(!*reset)
            ),
        }
    }
}

impl std::error::Error for ShapeError {}

impl Trace {
    /// Checks that the trace has one value per latch and one per input and step, and that a
    /// latch with a reset value starts at it (the simulator of the format authors refuses
    /// such a witness too).
    ///
    /// # Errors
    ///
    /// Returns the first mismatch.
    pub fn check_shape(&self, aig: &Aig) -> Result<(), ShapeError> {
        if self.init.len() != aig.latches().len() {
            return Err(ShapeError::InitWidth {
                expected: aig.latches().len(),
                found: self.init.len(),
            });
        }
        for (latch, (l, &value)) in aig.latches().iter().zip(&self.init).enumerate() {
            let reset = match l.init {
                Init::Zero => false,
                Init::One => true,
                Init::Free => continue,
            };
            if value != reset {
                return Err(ShapeError::InitContradictsReset { latch, reset });
            }
        }
        for (step, v) in self.steps.iter().enumerate() {
            if v.len() != aig.num_inputs() {
                return Err(ShapeError::StepWidth {
                    step,
                    expected: aig.num_inputs(),
                    found: v.len(),
                });
            }
        }
        Ok(())
    }
}

/// The value of every variable of a graph in each step of a trace, one bit per variable and
/// step.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Evaluation {
    /// Words per step.
    words: usize,
    /// Number of variables of the graph; variable 0 is false.
    num_vars: u32,
    steps: usize,
    /// The bits of step `t` start at word `t * words`; variable `v` is bit `v`.
    bits: Vec<u64>,
    bads: Vec<Lit>,
}

impl Evaluation {
    /// The number of steps.
    #[must_use]
    pub fn num_steps(&self) -> usize {
        self.steps
    }

    fn bit(&self, step: usize, var: u32) -> bool {
        self.bits[step * self.words + (var / 64) as usize] >> (var % 64) & 1 == 1
    }

    /// The value of `lit` in `step`, or `None` when the step or the variable does not exist.
    #[must_use]
    pub fn get(&self, step: usize, lit: Lit) -> Option<bool> {
        (step < self.steps && lit.var() <= self.num_vars)
            .then(|| self.bit(step, lit.var()) ^ lit.is_negated())
    }

    /// The value of `lit` in `step`. A step or variable that does not exist reads as a false
    /// variable, so a negated literal of it reads true; use [`Evaluation::get`] to tell.
    #[must_use]
    pub fn value(&self, step: usize, lit: Lit) -> bool {
        self.get(step, lit).unwrap_or(lit.is_negated())
    }

    /// Whether bad property `index` (in creation order) holds in `step`. A property or step
    /// that does not exist reads as false.
    #[must_use]
    pub fn bad_at(&self, index: usize, step: usize) -> bool {
        self.bads
            .get(index)
            .is_some_and(|&lit| self.get(step, lit) == Some(true))
    }
}

/// Evaluates `aig` on `trace`: step `t` reads the inputs of `trace.steps[t]`; a latch holds its
/// reset value in step 0 (a free latch takes `trace.init`) and the value of its next-state
/// literal of the step before afterwards. A missing trace value reads as false; call
/// [`Trace::check_shape`] first to refuse such a trace.
#[must_use]
pub fn eval(aig: &Aig, trace: &Trace) -> Evaluation {
    let num_vars = aig.num_vars();
    let words = num_vars as usize / 64 + 1;
    let mut e = Evaluation {
        words,
        num_vars,
        steps: trace.steps.len(),
        bits: vec![0u64; words * trace.steps.len()],
        bads: aig.bads().iter().map(|(_, l)| *l).collect(),
    };
    for (t, inputs) in trace.steps.iter().enumerate() {
        for var in 1..=num_vars {
            let value = match aig.node(var) {
                Some(Node::Input(i)) => inputs.get(i).copied().unwrap_or(false),
                Some(Node::Latch(id)) => match aig.latch(id) {
                    None => false,
                    Some(l) if t > 0 => e.bit(t - 1, l.next.var()) ^ l.next.is_negated(),
                    Some(l) => match l.init {
                        Init::Zero => false,
                        Init::One => true,
                        Init::Free => trace.init.get(id.index()).copied().unwrap_or(false),
                    },
                },
                Some(Node::And(a, b)) => {
                    (e.bit(t, a.var()) ^ a.is_negated()) && (e.bit(t, b.var()) ^ b.is_negated())
                }
                None => false,
            };
            if value {
                e.bits[t * words + (var / 64) as usize] |= 1 << (var % 64);
            }
        }
    }
    e
}

/// What a trace is claimed to show. The caller picks the model file: the miter `model.aig` for
/// a counterexample (`Bad`), the cover model `cover.aig` for a cover trace (`Cover`). Both
/// name a bad-state property of that file by its index.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Claim {
    /// A counterexample: bad-state property `i` of the file holds in the last step.
    Bad(u32),
    /// A cover trace: bad-state property `i` of the file (the cover target) holds in the last
    /// step.
    Cover(u32),
}

impl Claim {
    fn index(self) -> u32 {
        match self {
            Claim::Bad(i) | Claim::Cover(i) => i,
        }
    }
}

/// The result of a trace check that ran to the end.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TraceVerdict {
    /// The claimed property holds in the last step of the trace. It may hold in earlier steps
    /// too; `step` is always the last one.
    Confirmed {
        /// The last step, counted from 0.
        step: usize,
    },
    /// The claimed property does not hold in the last step.
    NotReached,
}

/// One diagnostic of the AIGER reader.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelIssue {
    /// The diagnostic code, `BIT02xx`.
    pub code: String,
    /// The message.
    pub message: String,
}

/// A model or trace that cannot be checked.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TraceError {
    /// The AIGER reader refused the model: its diagnostics, the first one first.
    Model(Vec<ModelIssue>),
    /// The graph of an accepted model could not be built.
    Graph(AigError),
    /// The model has a section a trace cannot judge: `constraint`, `justice` or `fairness`.
    Unsupported {
        /// The section.
        section: &'static str,
    },
    /// The claim names a bad-state property the model does not have (a model without a
    /// bad-state section has none).
    NoSuchProperty {
        /// The index claimed.
        index: u32,
        /// The number of bad-state properties.
        count: usize,
    },
    /// The trace is malformed.
    Witness(TraceFormatError),
    /// The trace does not fit the model.
    Shape(ShapeError),
    /// The property line of the trace does not name `b<index>`.
    ClaimNotNamed {
        /// The index claimed.
        index: u32,
    },
    /// The trace has no step.
    NoSteps,
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TraceError::Model(issues) => {
                f.write_str("model:")?;
                for (k, x) in issues.iter().enumerate() {
                    let sep = if k == 0 { " " } else { "; " };
                    write!(f, "{sep}{}: {}", x.code, x.message)?;
                }
                Ok(())
            }
            TraceError::Graph(e) => write!(f, "model: {e}"),
            TraceError::Unsupported { section } => {
                write!(
                    f,
                    "the model has a {section} section, a trace check refuses it"
                )
            }
            TraceError::NoSuchProperty { index, count } => {
                write!(
                    f,
                    "the model has {count} bad-state properties, the claim is {index}"
                )
            }
            TraceError::Witness(e) => write!(f, "trace: {e}"),
            TraceError::Shape(e) => write!(f, "trace: {e}"),
            TraceError::ClaimNotNamed { index } => {
                write!(f, "the property line of the trace does not name b{index}")
            }
            TraceError::NoSteps => write!(f, "the trace has no step"),
        }
    }
}

impl std::error::Error for TraceError {}

/// The graph of an AIGER model, for [`eval`]. The model is put in binary order first (inputs,
/// latches, gates in dependency order), so a variable keeps its number in the graph.
fn graph_of(m: &craft_aiger::Aig) -> Result<Aig, AigError> {
    let reencoded;
    let m = if m.is_binary_order() {
        m
    } else {
        reencoded = m.reencode();
        &reencoded
    };
    let mut b = Aig::builder();
    for _ in &m.inputs {
        b.input("");
    }
    let ids: Vec<_> = m
        .latches
        .iter()
        .map(|l| {
            let init = match l.reset {
                craft_aiger::Reset::Zero => Init::Zero,
                craft_aiger::Reset::One => Init::One,
                craft_aiger::Reset::Uninit => Init::Free,
            };
            b.latch("", init)
        })
        .collect();
    for g in &m.ands {
        b.and(Lit::from_raw(g.rhs0), Lit::from_raw(g.rhs1));
    }
    for (id, l) in ids.into_iter().zip(&m.latches) {
        b.set_next(id, Lit::from_raw(l.next));
    }
    for &lit in &m.bad {
        b.bad("", Lit::from_raw(lit));
    }
    b.finish()
}

/// Replays `trace` on `aig` with two rows of values, the current step and the one before, and
/// calls `each(step, row)` with the row of every variable in each step.
fn replay(aig: &Aig, trace: &Trace, mut each: impl FnMut(usize, &[bool])) {
    let num_vars = aig.num_vars();
    let n = num_vars as usize + 1;
    let (mut prev, mut cur) = (vec![false; n], vec![false; n]);
    let value = |row: &[bool], l: Lit| row[l.var() as usize] ^ l.is_negated();
    for (t, inputs) in trace.steps.iter().enumerate() {
        for var in 1..=num_vars {
            cur[var as usize] = match aig.node(var) {
                Some(Node::Input(i)) => inputs.get(i).copied().unwrap_or(false),
                Some(Node::Latch(id)) => match aig.latch(id) {
                    None => false,
                    Some(l) if t > 0 => value(&prev, l.next),
                    Some(l) => match l.init {
                        Init::Zero => false,
                        Init::One => true,
                        Init::Free => trace.init.get(id.index()).copied().unwrap_or(false),
                    },
                },
                Some(Node::And(a, b)) => value(&cur, a) && value(&cur, b),
                None => false,
            };
        }
        each(t, &cur);
        std::mem::swap(&mut prev, &mut cur);
    }
}

/// Whether bad property `index` of `aig` holds in the last step of `trace`.
fn bad_in_last_step(aig: &Aig, trace: &Trace, index: usize) -> bool {
    let Some((_, lit)) = aig.bads().get(index) else {
        return false;
    };
    let mut last = false;
    replay(aig, trace, |_, row| {
        last = row[lit.var() as usize] ^ lit.is_negated();
    });
    last
}

/// The first step in which each of the bad-state properties `bads` of the AIGER file `model`
/// holds on the witness text `trace`, or `None` when it holds in no step. This is the replay
/// of [`check_trace`] looking at every step, for a caller that must know whether a property
/// held *before* the step another one is claimed in.
///
/// Cost: as [`check_trace`], plus one value per property.
///
/// # Errors
///
/// Returns an error for a model the reader refuses, a property the model does not have, and a
/// trace that is malformed, does not fit the model or has no step.
pub fn first_hits(
    model: &[u8],
    trace: &str,
    bads: &[u32],
) -> Result<Vec<Option<usize>>, TraceError> {
    let (aig, trace) = load(model, trace)?;
    let mut lits = Vec::with_capacity(bads.len());
    for &index in bads {
        match aig.bads().get(index as usize) {
            Some((_, lit)) => lits.push(*lit),
            None => {
                return Err(TraceError::NoSuchProperty {
                    index,
                    count: aig.bads().len(),
                });
            }
        }
    }
    if trace.steps.is_empty() {
        return Err(TraceError::NoSteps);
    }
    let mut first = vec![None; lits.len()];
    replay(&aig, &trace, |t, row| {
        for (f, lit) in first.iter_mut().zip(&lits) {
            if f.is_none() && row[lit.var() as usize] ^ lit.is_negated() {
                *f = Some(t);
            }
        }
    });
    Ok(first)
}

/// Reads the model and the witness text and checks that the trace fits the model.
fn load(model: &[u8], trace: &str) -> Result<(Aig, Trace), TraceError> {
    let m = craft_aiger::read(model, "model").map_err(|d| {
        TraceError::Model(
            d.iter()
                .map(|x| ModelIssue {
                    code: x.code().as_str().to_owned(),
                    message: x.message.clone(),
                })
                .collect(),
        )
    })?;
    for (present, section) in [
        (!m.constraints.is_empty(), "constraint"),
        (!m.justice.is_empty(), "justice"),
        (!m.fairness.is_empty(), "fairness"),
    ] {
        if present {
            return Err(TraceError::Unsupported { section });
        }
    }
    let aig = graph_of(&m).map_err(TraceError::Graph)?;
    drop(m);
    let (_, trace) = read_witness(trace).map_err(TraceError::Witness)?;
    trace.check_shape(&aig).map_err(TraceError::Shape)?;
    Ok((aig, trace))
}

/// Checks that the witness text `trace` replays on the AIGER file `model` and that the claimed
/// bad-state property holds in the last step.
///
/// The model is read by `craft_aiger::read` (ASCII or binary) and refused when it has a
/// constraint, justice or fairness section. A free latch starts at the trace value. The
/// property line of the trace must name `b<claim>`. An earlier hit does not matter.
///
/// Cost: reading is linear in the file, and the reencoding of a model that is not in binary
/// order takes `O(A log A)` for `A` gates. The replay takes time linear in steps times
/// variables and keeps two rows of variable values, the current step and the one before, so
/// its memory does not grow with the number of steps.
///
/// # Errors
///
/// Returns an error for a model the reader refuses, a claim that names no property, and a
/// trace that is malformed, does not fit the model or does not name the claim. The errors come
/// in this order: the reader, an unsupported section, the claim index, the graph, the witness
/// text, the claim in the property line, the shape of the trace.
pub fn check_trace(model: &[u8], trace: &str, claim: Claim) -> Result<TraceVerdict, TraceError> {
    Model::read(model)?.check(trace, claim)
}

/// A model file read once for many trace checks: the graph of the AIGER file, read-only, so
/// threads share it by reference. [`check_trace`] is `Model::read` and one [`Model::check`].
#[derive(Debug)]
pub struct Model {
    /// The number of bad-state properties of the file, known even when the graph is refused.
    bads: usize,
    /// The graph, or why it is refused: reported by [`Model::check`] after the claim index, as
    /// [`check_trace`] always did.
    aig: Result<Aig, AigError>,
}

impl Model {
    /// Reads the AIGER file `model` as [`check_trace`] does. The cost is linear in the file (and
    /// `O(A log A)` for a file not in binary order): one serial parse, done once for all the
    /// checks against the model.
    ///
    /// # Errors
    ///
    /// Returns an error for a model the reader refuses or with a constraint, justice or
    /// fairness section.
    pub fn read(model: &[u8]) -> Result<Self, TraceError> {
        let m = craft_aiger::read(model, "model").map_err(|d| {
            TraceError::Model(
                d.iter()
                    .map(|x| ModelIssue {
                        code: x.code().as_str().to_owned(),
                        message: x.message.clone(),
                    })
                    .collect(),
            )
        })?;
        for (present, section) in [
            (!m.constraints.is_empty(), "constraint"),
            (!m.justice.is_empty(), "justice"),
            (!m.fairness.is_empty(), "fairness"),
        ] {
            if present {
                return Err(TraceError::Unsupported { section });
            }
        }
        Ok(Self {
            bads: m.bad.len(),
            aig: graph_of(&m),
        })
    }

    /// The graph of the file, `None` when it is refused.
    #[must_use]
    pub fn graph(&self) -> Option<&Aig> {
        self.aig.as_ref().ok()
    }

    /// [`check_trace`] on this model. Takes `&self` and keeps all scratch (two rows of values)
    /// in the call, so memory is the shared model plus one call's rows per thread.
    ///
    /// # Errors
    ///
    /// As [`check_trace`], except the model errors of [`Model::read`].
    pub fn check(&self, trace: &str, claim: Claim) -> Result<TraceVerdict, TraceError> {
        let index = claim.index();
        if usize::try_from(index).map_or(true, |i| i >= self.bads) {
            return Err(TraceError::NoSuchProperty {
                index,
                count: self.bads,
            });
        }
        let aig = self
            .aig
            .as_ref()
            .map_err(|e| TraceError::Graph(e.clone()))?;
        let (named, trace) = read_witness(trace).map_err(TraceError::Witness)?;
        if !named.iter().any(|&b| u32::try_from(b) == Ok(index)) {
            return Err(TraceError::ClaimNotNamed { index });
        }
        trace.check_shape(aig).map_err(TraceError::Shape)?;
        let Some(last) = trace.steps.len().checked_sub(1) else {
            return Err(TraceError::NoSteps);
        };
        Ok(if bad_in_last_step(aig, &trace, index as usize) {
            TraceVerdict::Confirmed { step: last }
        } else {
            TraceVerdict::NotReached
        })
    }

    /// For each bad-state property that the witness text `trace` names, whether it holds in some
    /// step of the replay: one trace that shows several properties, each in its own step. Cost and
    /// memory are those of [`Model::check`].
    ///
    /// # Errors
    ///
    /// As [`Model::check`]; [`TraceError::NoSuchProperty`] for a named property that the model does
    /// not have.
    pub fn hits(&self, trace: &str) -> Result<Vec<(u32, bool)>, TraceError> {
        let aig = self
            .aig
            .as_ref()
            .map_err(|e| TraceError::Graph(e.clone()))?;
        let (named, trace) = read_witness(trace).map_err(TraceError::Witness)?;
        let mut out = Vec::with_capacity(named.len());
        let mut lits = Vec::with_capacity(named.len());
        for b in named {
            let index = u32::try_from(b).unwrap_or(u32::MAX);
            let Some((_, l)) = aig.bads().get(b) else {
                let count = self.bads;
                return Err(TraceError::NoSuchProperty { index, count });
            };
            out.push((index, false));
            lits.push(*l);
        }
        trace.check_shape(aig).map_err(TraceError::Shape)?;
        if trace.steps.is_empty() {
            return Err(TraceError::NoSteps);
        }
        replay(aig, &trace, |_, row| {
            for ((_, hit), l) in out.iter_mut().zip(&lits) {
                *hit |= row[l.var() as usize] ^ l.is_negated();
            }
        });
        Ok(out)
    }
}

/// Reads `data` as a witness and checks that writing the result and reading it again gives the
/// same witness. For the fuzz targets: it never panics on any bytes.
///
/// # Panics
///
/// Panics when the round trip of an accepted witness differs (a bug).
#[cfg(feature = "testing")]
pub fn fuzz_one(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    if let Ok((bads, trace)) = read_witness(&text) {
        let mut out = Vec::new();
        write_trace(&trace, &bads, &mut out).unwrap_or_else(|e| panic!("{e}"));
        let again = read_witness(&String::from_utf8_lossy(&out));
        assert_eq!(again, Ok((bads, trace)));
    }
}

#[cfg(test)]
#[allow(clippy::many_single_char_names)]
mod tests {
    use super::*;
    use crate::testutil::counter;

    #[test]
    fn trace_round_trip() {
        let t = Trace {
            init: vec![true, false],
            steps: vec![vec![true, false, true], vec![false, false, false]],
        };
        let mut out = Vec::new();
        write_trace(&t, &[0, 2], &mut out).unwrap_or_else(|e| panic!("{e}"));
        let text = String::from_utf8_lossy(&out).into_owned();
        assert_eq!(text, "1\nb0 b2\n10\n101\n000\n.\n");
        assert_eq!(read_trace(&text), Ok(t.clone()));
        assert_eq!(read_witness(&text), Ok((vec![0, 2], t)));
    }

    #[test]
    fn trace_without_inputs_has_empty_lines() {
        let t = Trace {
            init: vec![false, false],
            steps: vec![vec![]; 2],
        };
        let mut out = Vec::new();
        write_trace(&t, &[0], &mut out).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(String::from_utf8_lossy(&out), "1\nb0\n00\n\n\n.\n");
        assert_eq!(read_trace(&String::from_utf8_lossy(&out)), Ok(t));
    }

    #[test]
    fn reader_refuses_bad_text_with_details() {
        assert_eq!(read_trace(""), Err(TraceFormatError::Empty));
        assert_eq!(
            read_trace("0\nb0\n"),
            Err(TraceFormatError::NotAWitness {
                found: "0".to_owned()
            })
        );
        assert_eq!(
            read_trace("1\nj0\n0\n.\n"),
            Err(TraceFormatError::BadPropertyLine {
                line: 2,
                token: "j0".to_owned()
            })
        );
        assert_eq!(
            read_trace("1\n"),
            Err(TraceFormatError::BadPropertyLine {
                line: 2,
                token: String::new()
            })
        );
        assert_eq!(
            read_trace("1\nb0\n0x\n.\n"),
            Err(TraceFormatError::BadValue {
                line: 3,
                found: 'x'
            })
        );
        assert_eq!(
            read_trace("1\nb0\n0\n01\n011\n.\n"),
            Err(TraceFormatError::WidthMismatch {
                line: 5,
                expected: 2,
                found: 3
            })
        );
        assert_eq!(
            read_trace("1\nb0\n0\n01\n"),
            Err(TraceFormatError::MissingTerminator)
        );
        let e = read_trace("1\nb0\n0\n01\n011\n.\n").err();
        assert_eq!(
            e.map(|e| e.to_string()),
            Some("line 5: 3 input values, the first step has 2".to_owned())
        );
    }

    #[test]
    fn eval_counter_reaches_bad_at_step_3() {
        let (aig, [l0, l1]) = counter();
        let t = Trace {
            init: vec![false, false],
            steps: vec![vec![]; 5],
        };
        assert_eq!(t.check_shape(&aig), Ok(()));
        let e = eval(&aig, &t);
        assert_eq!(e.num_steps(), 5);
        let bad: Vec<bool> = (0..5).map(|s| e.bad_at(0, s)).collect();
        assert_eq!(bad, [false, false, false, true, false]);
        let count: Vec<u8> = (0..5)
            .map(|s| u8::from(e.value(s, l0)) + 2 * u8::from(e.value(s, l1)))
            .collect();
        assert_eq!(count, [0, 1, 2, 3, 0]);
        assert!(!e.bad_at(1, 3), "no such property");
        assert!(!e.bad_at(0, 9), "no such step");
    }

    #[test]
    fn free_latch_takes_trace_init() {
        // The free latch follows two latches with a reset and toggles, so a wrong index or a
        // wrong next-state rule changes the values.
        let mut b = Aig::builder();
        let z = b.latch("z", Init::Zero);
        let o = b.latch("o", Init::One);
        let f = b.latch("f", Init::Free);
        let (lz, lo, lf) = (b.latch_lit(z), b.latch_lit(o), b.latch_lit(f));
        b.set_next(z, lz);
        b.set_next(o, lo);
        b.set_next(f, !lf);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        for fv in [false, true] {
            let t = Trace {
                init: vec![false, true, fv],
                steps: vec![vec![]; 3],
            };
            assert_eq!(t.check_shape(&aig), Ok(()));
            let e = eval(&aig, &t);
            let got: Vec<bool> = (0..3).map(|s| e.value(s, lf)).collect();
            assert_eq!(got, [fv, !fv, fv]);
            for s in 0..3 {
                assert!(!e.value(s, lz));
                assert!(e.value(s, lo));
            }
        }
    }

    #[test]
    fn init_that_contradicts_a_reset_is_refused() {
        let (aig, _) = counter();
        let t = Trace {
            init: vec![false, true],
            steps: vec![],
        };
        let e = t.check_shape(&aig).err();
        assert_eq!(
            e.clone(),
            Some(ShapeError::InitContradictsReset {
                latch: 1,
                reset: false
            })
        );
        assert_eq!(
            e.map(|e| e.to_string()),
            Some("latch 1 resets to 0, the trace starts it at 1".to_owned())
        );
        let mut b = Aig::builder();
        let o = b.latch("o", Init::One);
        let lo = b.latch_lit(o);
        b.set_next(o, lo);
        let one = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let t = Trace {
            init: vec![false],
            steps: vec![],
        };
        assert_eq!(
            t.check_shape(&one),
            Err(ShapeError::InitContradictsReset {
                latch: 0,
                reset: true
            })
        );
    }

    #[test]
    fn comments_before_and_text_after_the_dot() {
        let t = Trace {
            init: vec![true],
            steps: vec![vec![false]],
        };
        assert_eq!(
            read_trace("c made by\nc a tool\n1\nb0\n1\n0\n.\n"),
            Ok(t.clone())
        );
        // The line numbers count the comment lines.
        assert_eq!(
            read_trace("c x\n1\nb0\n1x\n.\n"),
            Err(TraceFormatError::BadValue {
                line: 4,
                found: 'x'
            })
        );
        assert_eq!(read_trace("1\nb0\n1\n0\n.\n \n\n"), Ok(t));
        assert_eq!(
            read_trace("1\nb0\n1\n0\n.\nc more\n"),
            Err(TraceFormatError::TrailingText { line: 6 })
        );
        assert_eq!(
            read_trace("1\nb0\n1\n0\n.\n1\nb0\n"),
            Err(TraceFormatError::TrailingText { line: 6 })
        );
        assert_eq!(
            TraceFormatError::TrailingText { line: 6 }.to_string(),
            "line 6: text after the final line ."
        );
    }

    #[test]
    fn bitset_holds_more_than_64_variables() {
        let mut b = Aig::builder();
        let ins: Vec<Lit> = (0..130).map(|i| b.input(format!("i{i}"))).collect();
        let g = b.and(ins[0], ins[129]);
        b.bad("p", g);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut hot: Vec<bool> = (0..130usize).map(|i| i.is_multiple_of(3)).collect();
        hot[129] = true;
        let hot_at = |i: usize| i.is_multiple_of(3) || i == 129;
        let t = Trace {
            init: vec![],
            steps: vec![hot.clone(), vec![false; 130], hot],
        };
        let e = eval(&aig, &t);
        let got: Vec<bool> = (0..3).map(|s| e.bad_at(0, s)).collect();
        assert_eq!(got, [true, false, true]);
        assert_eq!(e.get(0, ins[129]), Some(true));
        assert_eq!(e.get(1, ins[129]), Some(false));
        assert_eq!(e.get(3, ins[0]), None);
        for (i, &l) in ins.iter().enumerate() {
            assert_eq!(e.get(0, l), Some(hot_at(i)), "input {i}");
            assert_eq!(e.get(1, l), Some(false), "input {i}");
        }
    }

    #[test]
    fn missing_step_or_variable_reads_as_a_false_variable() {
        let (aig, [l0, _]) = counter();
        let e = eval(
            &aig,
            &Trace {
                init: vec![false, false],
                steps: vec![vec![]],
            },
        );
        assert_eq!(e.get(5, l0), None);
        assert!(!e.value(5, l0));
        assert!(e.value(5, !l0));
    }

    #[cfg(feature = "testing")]
    #[test]
    fn fuzz_one_accepts_any_bytes() {
        fuzz_one(b"1\nb0\n01\n10\n.\n");
        fuzz_one(b"c\n1\nb3 b4\n\n\n\n.\n");
        fuzz_one(&[0xff, 0x00, b'1', b'\n']);
        fuzz_one(b"");
    }

    #[test]
    fn shape_errors_name_the_mismatch() {
        let (aig, _) = counter();
        let t = Trace {
            init: vec![false],
            steps: vec![],
        };
        let e = t.check_shape(&aig).err();
        assert_eq!(
            e.clone(),
            Some(ShapeError::InitWidth {
                expected: 2,
                found: 1
            })
        );
        assert_eq!(
            e.map(|e| e.to_string()),
            Some("the trace has 1 latch values, the graph 2 latches".to_owned())
        );
        let t = Trace {
            init: vec![false, false],
            steps: vec![vec![], vec![true]],
        };
        assert_eq!(
            t.check_shape(&aig),
            Err(ShapeError::StepWidth {
                step: 1,
                expected: 0,
                found: 1
            })
        );
    }

    #[test]
    fn inputs_and_gates_are_evaluated() {
        let mut b = Aig::builder();
        let x = b.input("x");
        let y = b.input("y");
        let g = b.and(x, !y);
        b.bad("p", g);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let t = Trace {
            init: vec![],
            steps: vec![vec![true, false], vec![true, true], vec![false, false]],
        };
        let e = eval(&aig, &t);
        let got: Vec<bool> = (0..3).map(|s| e.bad_at(0, s)).collect();
        assert_eq!(got, [true, false, false]);
    }
}
