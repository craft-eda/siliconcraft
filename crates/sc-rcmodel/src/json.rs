//! JSON as the format uses it: a tree with its keys in order, read within limits, and the one text that
//! the format has for it.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt::{self, Write as _};

use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};

use crate::fault::{Fault, RCM0101, RCM0102};

/// The most that a reader takes. Each is checked before memory is taken for what is beyond it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Bytes of the file.
    pub bytes: usize,
    /// Objects and lists within each other.
    pub depth: usize,
    /// Bytes of one text.
    pub text: usize,
    /// Numbers and `null` in the file.
    pub values: usize,
    /// Axes of a record.
    pub axes: usize,
    /// Points of a record: of all its axes together, and so of each.
    pub points: usize,
    /// Shapes of a record.
    pub shapes: usize,
    /// Parameters of a record.
    pub parameters: usize,
    /// Terms of the sums and linings of all records, each at all points of its record.
    pub terms: usize,
    /// Layers, kinds of vias, sources, or corners.
    pub names: usize,
    /// Sets of geometry, of resistance, or of capacitance.
    pub sets: usize,
    /// Masks of a layer.
    pub masks: usize,
    /// Numbers of a set of geometry.
    pub geometry: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            bytes: 1 << 30,
            depth: 16,
            text: 4096,
            values: 40_000_000,
            axes: 4,
            points: 1000,
            shapes: 256,
            parameters: 16,
            terms: 100_000_000,
            names: 256,
            sets: 64,
            masks: 16,
            geometry: 500_000,
        }
    }
}

/// A value.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A finite number.
    Number(f64),
    /// A text.
    Text(String),
    /// A list with something else than numbers in it, or an empty one.
    List(Vec<Json>),
    /// A list of numbers and `null`.
    Numbers(Numbers),
    /// An object, with its keys in order.
    Map(Vec<(String, Json)>),
}

/// A list of numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Numbers {
    /// The numbers; `None` for `null`.
    pub values: Vec<Option<f64>>,
    /// How many are on one line of the text, when they are values over axes. 0 for any other list.
    pub run: usize,
}

struct Seed<'a> {
    limits: &'a Limits,
    /// Numbers and `null` that may still come.
    left: &'a Cell<usize>,
    /// Objects and lists that may still open.
    depth: usize,
}

/// Begins the message of an error that is a limit and not a mistake in the text.
const LIMIT: &str = "more than ";

/// Zero has one form.
fn plain(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

impl Seed<'_> {
    /// Counts a number or `null`.
    fn count<E: Error>(&self) -> Result<(), E> {
        let Some(left) = self.left.get().checked_sub(1) else {
            let limit = self.limits.values;
            return Err(E::custom(format_args!("{LIMIT}{limit} numbers and `null`")));
        };
        self.left.set(left);
        Ok(())
    }

    fn number<E: Error>(&self, x: f64) -> Result<Json, E> {
        self.count().map(|()| Json::Number(plain(x)))
    }

    fn deeper<E: Error>(&self) -> Result<Self, E> {
        let limit = self.limits.depth;
        let depth = self.depth.checked_sub(1).ok_or_else(|| {
            E::custom(format_args!(
                "{LIMIT}{limit} objects and lists within each other"
            ))
        })?;
        Ok(Self { depth, ..*self })
    }

    fn text<E: Error>(&self, v: &str) -> Result<String, E> {
        let limit = self.limits.text;
        if v.len() > limit {
            return Err(E::custom(format_args!("{LIMIT}{limit} bytes in a text")));
        }
        Ok(v.to_owned())
    }
}

impl<'de> DeserializeSeed<'de> for Seed<'_> {
    type Value = Json;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Json, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed<'_> {
    type Value = Json;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value")
    }

    fn visit_unit<E: Error>(self) -> Result<Json, E> {
        self.count().map(|()| Json::Null)
    }

    fn visit_bool<E: Error>(self, v: bool) -> Result<Json, E> {
        Ok(Json::Bool(v))
    }

    #[expect(clippy::cast_precision_loss, reason = "a number is the nearest double")]
    fn visit_u64<E: Error>(self, v: u64) -> Result<Json, E> {
        self.number(v as f64)
    }

    #[expect(clippy::cast_precision_loss, reason = "a number is the nearest double")]
    fn visit_i64<E: Error>(self, v: i64) -> Result<Json, E> {
        self.number(v as f64)
    }

    fn visit_f64<E: Error>(self, v: f64) -> Result<Json, E> {
        self.number(v)
    }

    fn visit_str<E: Error>(self, v: &str) -> Result<Json, E> {
        self.text(v).map(Json::Text)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let inner = self.deeper()?;
        let next = || Seed { ..inner };
        // Most lists are numbers, which take less than a tree.
        let mut numbers = Vec::new();
        let mut first = None;
        while let Some(v) = seq.next_element_seed(next())? {
            match v {
                Json::Number(x) => numbers.push(Some(x)),
                Json::Null => numbers.push(None),
                other => {
                    first = Some(other);
                    break;
                }
            }
        }
        let Some(first) = first else {
            return Ok(if numbers.is_empty() {
                Json::List(Vec::new())
            } else {
                Json::Numbers(Numbers {
                    values: numbers,
                    run: 0,
                })
            });
        };
        let before = numbers.into_iter();
        let mut all: Vec<Json> = before.map(|x| x.map_or(Json::Null, Json::Number)).collect();
        all.push(first);
        while let Some(v) = seq.next_element_seed(next())? {
            all.push(v);
        }
        Ok(Json::List(all))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let inner = self.deeper()?;
        let mut all: Vec<(String, Json)> = Vec::new();
        let mut seen = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let key = inner.text::<A::Error>(&key)?;
            if !seen.insert(key.clone()) {
                let text = format_args!("the key `{key}` is there twice");
                return Err(A::Error::custom(text));
            }
            let value = map.next_value_seed(Seed { ..inner })?;
            all.push((key, value));
        }
        Ok(Json::Map(all))
    }
}

/// Reads one value and nothing behind it.
pub(crate) fn parse(bytes: &[u8], limits: &Limits) -> Result<Json, Fault> {
    if bytes.len() > limits.bytes {
        let text = format!("{LIMIT}{} bytes", limits.bytes);
        return Err(Fault::new(RCM0102, "", text));
    }
    let left = Cell::new(limits.values);
    let seed = Seed {
        limits,
        left: &left,
        depth: limits.depth,
    };
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let found = seed.deserialize(&mut de).and_then(|v| de.end().map(|()| v));
    found.map_err(|e| {
        let text = e.to_string();
        let is_limit = text.starts_with(LIMIT);
        Fault::new(if is_limit { RCM0102 } else { RCM0101 }, "", text)
    })
}

/// The most characters of a line with more than one value, without a comma behind it.
const WIDTH: usize = 160;

fn write_text(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The shortest digits that give the same number, without an exponent.
fn write_number(out: &mut String, x: f64) {
    let _ = write!(out, "{}", plain(x));
}

fn write_numbers(out: &mut String, values: &[Option<f64>], space: &str) {
    for (i, x) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
            out.push_str(space);
        }
        match x {
            Some(x) => write_number(out, *x),
            None => out.push_str("null"),
        }
    }
}

/// Begins a line and gives its place.
fn line(out: &mut String, depth: usize) -> usize {
    out.push('\n');
    let start = out.len();
    out.extend(std::iter::repeat_n(' ', depth));
    start
}

impl Json {
    /// Whether a list of values in it has more than one line.
    fn has_lines(&self) -> bool {
        match self {
            Self::Numbers(n) => n.run > 0 && n.values.len() > n.run,
            Self::List(l) => l.iter().any(Self::has_lines),
            Self::Map(m) => m.iter().any(|(_, v)| v.has_lines()),
            _ => false,
        }
    }

    /// Whether it has no entries that could have lines of their own.
    fn is_whole(&self) -> bool {
        match self {
            Self::List(l) => l.is_empty(),
            Self::Map(m) => m.is_empty(),
            Self::Numbers(_) => false,
            _ => true,
        }
    }

    /// `space` is what follows a comma and a colon.
    fn write_on_one_line(&self, out: &mut String, space: &str) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Number(x) => write_number(out, *x),
            Self::Text(s) => write_text(out, s),
            Self::Numbers(n) => {
                out.push('[');
                write_numbers(out, &n.values, space);
                out.push(']');
            }
            Self::List(l) => {
                out.push('[');
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                        out.push_str(space);
                    }
                    v.write_on_one_line(out, space);
                }
                out.push(']');
            }
            Self::Map(m) => {
                out.push('{');
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                        out.push_str(space);
                    }
                    write_text(out, k);
                    out.push(':');
                    out.push_str(space);
                    v.write_on_one_line(out, space);
                }
                out.push('}');
            }
        }
    }

    /// `depth` is the indent of the line that the value begins on, `start` where that line begins.
    fn write(&self, out: &mut String, depth: usize, start: usize) {
        if !self.has_lines() {
            let before = out.len();
            self.write_on_one_line(out, " ");
            let length = out.get(start..).map_or(0, |l| l.chars().count());
            if length <= WIDTH || self.is_whole() {
                return;
            }
            out.truncate(before);
        }
        // Each entry has a line, and the last one has the closing bracket.
        let begin = |out: &mut String, i: usize| {
            if i > 0 {
                out.push(',');
            }
            line(out, depth + 1)
        };
        match self {
            Self::Numbers(n) if n.run > 0 => {
                out.push('[');
                for (i, run) in n.values.chunks(n.run).enumerate() {
                    // The first run stays on the line of the key.
                    if i > 0 {
                        begin(out, i);
                    }
                    write_numbers(out, run, " ");
                }
                out.push(']');
            }
            Self::Numbers(n) => {
                out.push('[');
                for (i, x) in n.values.iter().enumerate() {
                    begin(out, i);
                    write_numbers(out, std::slice::from_ref(x), " ");
                }
                out.push(']');
            }
            Self::List(l) => {
                out.push('[');
                for (i, v) in l.iter().enumerate() {
                    let start = begin(out, i);
                    v.write(out, depth + 1, start);
                }
                out.push(']');
            }
            Self::Map(m) => {
                out.push('{');
                for (i, (k, v)) in m.iter().enumerate() {
                    let start = begin(out, i);
                    write_text(out, k);
                    out.push_str(": ");
                    v.write(out, depth + 1, start);
                }
                out.push('}');
            }
            _ => self.write_on_one_line(out, " "),
        }
    }

    /// The text without a space or a line feed.
    pub(crate) fn to_compact(&self) -> String {
        let mut out = String::new();
        self.write_on_one_line(&mut out, "");
        out
    }

    /// The text of a file with this value.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0, 0);
        out.push('\n');
        out
    }
}
