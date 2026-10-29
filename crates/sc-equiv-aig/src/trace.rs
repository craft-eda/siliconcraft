//! Traces in the AIGER witness format and their evaluation on a graph.
//!
//! A witness file is: the line `1`, a line of the violated properties (`b0 b3`), the initial
//! value of every latch as `0` and `1` characters, one line of input values per step, and a
//! line with a dot. The evaluation is two-valued; a trace gives every free value, so there is
//! nothing to guess. A line that holds an `x` (a value that does not matter) is refused: the
//! checker needs a full trace.

use std::fmt;
use std::io::{self, Write};

use crate::aig::{Aig, Init, Lit, Node};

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
    let mut lines = text.lines().enumerate().map(|(i, l)| (i + 1, l.trim_end()));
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
        }
    }
}

impl std::error::Error for ShapeError {}

impl Trace {
    /// Checks that the trace has one value per latch and one per input and step.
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

/// The value of every variable of a graph in each step of a trace.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Evaluation {
    /// Per step, the value of variable `v` at index `v`; variable 0 is false.
    values: Vec<Vec<bool>>,
    bads: Vec<Lit>,
}

impl Evaluation {
    /// The number of steps.
    #[must_use]
    pub fn num_steps(&self) -> usize {
        self.values.len()
    }

    /// The value of `lit` in `step`. A step or variable that does not exist reads as false.
    #[must_use]
    pub fn value(&self, step: usize, lit: Lit) -> bool {
        let v = self
            .values
            .get(step)
            .and_then(|s| s.get(lit.var() as usize))
            .copied()
            .unwrap_or(false);
        v ^ lit.is_negated()
    }

    /// Whether bad property `index` (in creation order) holds in `step`. A property or step
    /// that does not exist reads as false.
    #[must_use]
    pub fn bad_at(&self, index: usize, step: usize) -> bool {
        self.bads
            .get(index)
            .is_some_and(|&lit| step < self.values.len() && self.value(step, lit))
    }
}

/// Evaluates `aig` on `trace`: step `t` reads the inputs of `trace.steps[t]`; a latch holds its
/// reset value in step 0 (a free latch takes `trace.init`) and the value of its next-state
/// literal of the step before afterwards. A missing trace value reads as false; call
/// [`Trace::check_shape`] first to refuse such a trace.
#[must_use]
pub fn eval(aig: &Aig, trace: &Trace) -> Evaluation {
    let size = aig.num_vars() as usize + 1;
    let mut values: Vec<Vec<bool>> = Vec::with_capacity(trace.steps.len());
    for (t, inputs) in trace.steps.iter().enumerate() {
        let mut cur = vec![false; size];
        for var in 1..=aig.num_vars() {
            let value = match aig.node(var) {
                Some(Node::Input(i)) => inputs.get(i).copied().unwrap_or(false),
                Some(Node::Latch(id)) => match aig.latch(id) {
                    None => false,
                    Some(l) if t > 0 => {
                        let prev = &values[t - 1];
                        prev.get(l.next.var() as usize).copied().unwrap_or(false)
                            ^ l.next.is_negated()
                    }
                    Some(l) => match l.init {
                        Init::Zero => false,
                        Init::One => true,
                        Init::Free => trace.init.get(id.index()).copied().unwrap_or(false),
                    },
                },
                Some(Node::And(a, b)) => {
                    (cur[a.var() as usize] ^ a.is_negated())
                        && (cur[b.var() as usize] ^ b.is_negated())
                }
                None => false,
            };
            cur[var as usize] = value;
        }
        values.push(cur);
    }
    Evaluation {
        values,
        bads: aig.bads().iter().map(|(_, l)| *l).collect(),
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
        let mut b = Aig::builder();
        let f = b.latch("f", Init::Free);
        let z = b.latch("z", Init::Zero);
        let o = b.latch("o", Init::One);
        let (lf, lz, lo) = (b.latch_lit(f), b.latch_lit(z), b.latch_lit(o));
        b.set_next(f, lf);
        b.set_next(z, lz);
        b.set_next(o, lo);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        for fv in [false, true] {
            let t = Trace {
                // The values of the latches with a reset are ignored.
                init: vec![fv, true, false],
                steps: vec![vec![]; 2],
            };
            let e = eval(&aig, &t);
            for s in 0..2 {
                assert_eq!(e.value(s, lf), fv);
                assert!(!e.value(s, lz));
                assert!(e.value(s, lo));
            }
        }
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
