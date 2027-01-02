//! The connectivity that `-of_objects` and `-filter` read: which net a pin is on, which pins a
//! net or a cell has, and the direction of a pin. It is made from the flat source of the
//! build ([`GraphInput`]) and only when the constraints have such a query.
//!
//! A net of the flat source stands for all the nets a hierarchy joined into it, so the
//! segments of a net (`get_nets -segments`) are the net itself, and a pin of a hierarchy is
//! a name of the net behind it.
//!
//! Filter expressions (`-filter`) are: a comparison `@attribute == value`, `!=` or
//! `=~` (a glob), an attribute alone (a flag) or `!` an attribute, joined by `&&` and `||`
//! with parentheses; `and` and `or` are the words of `&&` and `||`. The attributes are `pin_direction` (`in`, `out` or `inout`),
//! `is_sequential` (a flag of cells and of pins of such cells), `full_name` and `name` (the
//! last level). The `@` before an attribute is optional.

use crate::source::{GraphInput, PinKind, SrcPin};
use craft_db::library::PinDirection;

/// The connectivity of a flat source.
pub struct Topo<'a> {
    input: &'a GraphInput,
    /// The net of each pin, by position in `input.pins`; `u32::MAX` for none.
    net_of: Vec<u32>,
    /// The first entry of each cell in `cell_pins`, then the end.
    cell_start: Vec<u32>,
    /// The positions in `input.pins` of the pins of each cell, by cell.
    cell_pins: Vec<u32>,
}

impl<'a> Topo<'a> {
    /// The connectivity of `input`.
    #[must_use]
    pub fn new(input: &'a GraphInput) -> Topo<'a> {
        let mut net_of = vec![u32::MAX; input.pins.len()];
        for (n, net) in input.nets.iter().enumerate() {
            let n = u32::try_from(n).unwrap_or(u32::MAX);
            for p in net.driver.iter().chain(&net.sinks) {
                if let Some(i) = Self::index_in(input, *p) {
                    net_of[i] = n;
                }
            }
        }
        let cells = input.cells.len();
        let mut count = vec![0_u32; cells + 1];
        for p in &input.pins {
            if let Some(c) = p.cell {
                count[c as usize + 1] += 1;
            }
        }
        for i in 0..cells {
            count[i + 1] += count[i];
        }
        let mut fill = count.clone();
        let mut cell_pins = vec![0_u32; count[cells] as usize];
        for (i, p) in input.pins.iter().enumerate() {
            if let Some(c) = p.cell {
                let slot = &mut fill[c as usize];
                cell_pins[*slot as usize] = u32::try_from(i).unwrap_or(u32::MAX);
                *slot += 1;
            }
        }
        Topo {
            input,
            net_of,
            cell_start: count,
            cell_pins,
        }
    }

    fn index_in(input: &GraphInput, pin: SrcPin) -> Option<usize> {
        input.pins.binary_search_by_key(&pin.0, |p| p.id.0).ok()
    }

    /// The kind of a pin.
    #[must_use]
    pub fn kind(&self, pin: SrcPin) -> Option<PinKind> {
        Self::index_in(self.input, pin).map(|i| self.input.pins[i].kind)
    }

    /// The net a pin is on.
    #[must_use]
    pub fn net_of(&self, pin: SrcPin) -> Option<u32> {
        let i = Self::index_in(self.input, pin)?;
        Some(self.net_of[i]).filter(|&n| n != u32::MAX)
    }

    /// The cell of a pin; none for a port.
    #[must_use]
    pub fn cell_of(&self, pin: SrcPin) -> Option<u32> {
        Self::index_in(self.input, pin).and_then(|i| self.input.pins[i].cell)
    }

    /// The pins on a net: the driver, then the sinks.
    #[must_use]
    pub fn pins_of_net(&self, net: u32) -> Vec<SrcPin> {
        self.input
            .nets
            .get(net as usize)
            .map(|n| n.driver.iter().chain(&n.sinks).copied().collect())
            .unwrap_or_default()
    }

    /// The pins of a cell, in pin ID order.
    #[must_use]
    pub fn pins_of_cell(&self, cell: u32) -> Vec<SrcPin> {
        let (a, b) = match (
            self.cell_start.get(cell as usize),
            self.cell_start.get(cell as usize + 1),
        ) {
            (Some(&a), Some(&b)) => (a as usize, b as usize),
            _ => return Vec::new(),
        };
        self.cell_pins[a..b]
            .iter()
            .map(|&i| self.input.pins[i as usize].id)
            .collect()
    }
}

/// The direction of a pin as the filter reads it.
#[must_use]
pub fn direction(kind: PinKind) -> &'static str {
    match kind {
        PinKind::InPort | PinKind::CellIn => "in",
        PinKind::OutPort | PinKind::CellOut => "out",
        PinKind::CellOther(dir) => match dir {
            PinDirection::Input => "in",
            PinDirection::Output => "out",
            PinDirection::Inout | PinDirection::Internal => "inout",
        },
        PinKind::InOutPort | PinKind::CellInOut => "inout",
    }
}

/// A parsed filter expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Filter {
    /// `@attribute` or `!@attribute`: a flag, and whether it must be false.
    Flag(String, bool),
    /// `@attribute op value`.
    Cmp(String, Op, String),
    /// Both hold.
    And(Box<Filter>, Box<Filter>),
    /// One holds.
    Or(Box<Filter>, Box<Filter>),
}

/// A comparison of a filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// `==`.
    Eq,
    /// `!=`.
    Ne,
    /// `=~`: the value is a glob, parsed once when the filter is.
    Glob(craft_text::glob::Pattern),
}

/// The attributes of an object that a filter reads. Every attribute is a function of the object
/// alone (never of the connectivity around it), so the object of a resolution and the object an
/// edit adds ([`super::log::EditObject`]) are judged by the one evaluator [`holds`].
///
/// Each attribute is `Err` with the reason when the object has no such attribute.
#[allow(
    clippy::missing_errors_doc,
    reason = "every method says its Err in the one sentence above"
)]
pub trait ObjAttrs {
    /// `in`, `out` or `inout`; the reason when the object is no pin.
    fn pin_direction(&self) -> Result<&'static str, String>;
    /// Whether the cell, or the cell of the pin, is a register; the reason when the object has
    /// no such flag.
    fn is_sequential(&self) -> Result<bool, String>;
    /// The full name of the object.
    fn full_name(&self) -> Result<String, String>;
    /// The last level of the name.
    fn leaf_name(&self) -> Result<String, String> {
        Ok(craft_core::hier_name::split_leaf(&self.full_name()?)
            .1
            .to_owned())
    }
}

/// Whether the filter `f` holds on the object `o`. Every glob step comes out of `budget`;
/// `Ok(None)` when it runs out. `Err` is the reason an attribute is not defined for the object.
///
/// # Errors
/// The reason an attribute is not defined for the object, or `is not a flag`.
pub fn holds(f: &Filter, o: &dyn ObjAttrs, budget: &mut u64) -> Result<Option<bool>, String> {
    Ok(match f {
        Filter::And(a, b) => match holds(a, o, budget)? {
            Some(true) => holds(b, o, budget)?,
            other => other,
        },
        Filter::Or(a, b) => match holds(a, o, budget)? {
            Some(false) => holds(b, o, budget)?,
            other => other,
        },
        Filter::Flag(name, negate) => {
            let v = match name.as_str() {
                "is_sequential" => o.is_sequential()?,
                other => return Err(format!("`{other}` is not a flag")),
            };
            Some(v != *negate)
        }
        Filter::Cmp(name, op, value) => {
            let text = match name.as_str() {
                "pin_direction" => o.pin_direction()?.to_owned(),
                "is_sequential" => o.is_sequential()?.to_string(),
                "full_name" => o.full_name()?,
                "name" => o.leaf_name()?,
                other => return Err(format!("the attribute `{other}` is not read")),
            };
            match op {
                Op::Eq => Some(text == *value),
                Op::Ne => Some(text != *value),
                Op::Glob(pattern) => pattern.matches(&text, budget),
            }
        }
    })
}

/// The attributes a filter can read.
pub const ATTRIBUTES: [&str; 4] = ["pin_direction", "is_sequential", "full_name", "name"];

/// The deepest nesting of parentheses a filter may have, and the most operands it may join:
/// the filter is file content, and the parser and the evaluation recurse on its tree.
pub const MAX_FILTER_DEPTH: usize = 64;

/// What is wrong with a filter expression.
#[derive(Debug, PartialEq, Eq)]
pub enum FilterError {
    /// The expression breaks the syntax.
    Syntax(String),
    /// An attribute that the filter does not read.
    Attribute(String),
    /// The expression nests deeper than [`MAX_FILTER_DEPTH`].
    Depth,
}

impl std::fmt::Display for FilterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FilterError::Syntax(m) | FilterError::Attribute(m) => f.write_str(m),
            FilterError::Depth => write!(
                f,
                "the expression nests or joins more than {MAX_FILTER_DEPTH} levels"
            ),
        }
    }
}

type Res<T> = Result<T, FilterError>;

fn syntax<T>(m: impl Into<String>) -> Res<T> {
    Err(FilterError::Syntax(m.into()))
}

/// The state of the parser: the tokens, the position and the height of the tree so far.
struct Parser<'t> {
    t: &'t [String],
    at: usize,
    /// The parentheses open at the position.
    depth: usize,
}

/// Parses a filter expression.
///
/// # Errors
/// What is wrong: a character, a missing value ([`FilterError::Syntax`]), an attribute that
/// is not read ([`FilterError::Attribute`]) or a tree deeper than [`MAX_FILTER_DEPTH`].
pub fn parse_filter(text: &str) -> Result<Filter, FilterError> {
    let toks = tokens(text)?;
    let mut p = Parser {
        t: &toks,
        at: 0,
        depth: 0,
    };
    let (f, _) = p.or()?;
    if p.at != toks.len() {
        return syntax(format!("`{}` follows the expression", toks[p.at]));
    }
    Ok(f)
}

fn tokens(text: &str) -> Res<Vec<String>> {
    let mut out = Vec::new();
    let cs: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '(' || c == ')' {
            out.push(c.to_string());
            i += 1;
        } else if c == '!' && cs.get(i + 1) == Some(&'=') {
            out.push("!=".to_owned());
            i += 2;
        } else if c == '!' {
            out.push("!".to_owned());
            i += 1;
        } else if (c == '=' && matches!(cs.get(i + 1), Some('=' | '~')))
            || (c == '&' && cs.get(i + 1) == Some(&'&'))
            || (c == '|' && cs.get(i + 1) == Some(&'|'))
        {
            out.push(cs[i..i + 2].iter().collect());
            i += 2;
        } else if c == '"' || c == '\'' {
            let end = cs[i + 1..]
                .iter()
                .position(|x| *x == c)
                .ok_or_else(|| FilterError::Syntax("a quote is not closed".to_owned()))?;
            out.push(format!(
                "\u{1}{}",
                cs[i + 1..i + 1 + end].iter().collect::<String>()
            ));
            i += end + 2;
        } else if matches!(c, '=' | '&' | '|') {
            return syntax(format!("`{c}` is not an operator of the filter"));
        } else {
            let start = i;
            #[allow(
                clippy::nonminimal_bool,
                reason = "the operator starts are listed one by one"
            )]
            while i < cs.len()
                && !cs[i].is_whitespace()
                && !matches!(cs[i], '(' | ')' | '"' | '\'')
                && !(cs[i] == '!' && cs.get(i + 1) == Some(&'='))
                && !(cs[i] == '=' && matches!(cs.get(i + 1), Some('=' | '~')))
                && !(cs[i] == '&' && cs.get(i + 1) == Some(&'&'))
                && !(cs[i] == '|' && cs.get(i + 1) == Some(&'|'))
            {
                i += 1;
            }
            let word: String = cs[start..i].iter().collect();
            // `and` and `or` are the words of `&&` and `||`.
            out.push(match word.as_str() {
                "and" => "&&".to_owned(),
                "or" => "||".to_owned(),
                _ => word,
            });
        }
    }
    if out.is_empty() {
        return syntax("the expression is empty");
    }
    Ok(out)
}

impl Parser<'_> {
    /// `a || b || c`, with the height of the tree it made. A left-nested chain is as deep as
    /// it is long, so the height counts the operands too.
    fn or(&mut self) -> Res<(Filter, usize)> {
        let (mut left, mut h) = self.and()?;
        while self.t.get(self.at).is_some_and(|x| x == "||") {
            self.at += 1;
            let (right, hr) = self.and()?;
            h = h.max(hr) + 1;
            if h > MAX_FILTER_DEPTH {
                return Err(FilterError::Depth);
            }
            left = Filter::Or(Box::new(left), Box::new(right));
        }
        Ok((left, h))
    }

    fn and(&mut self) -> Res<(Filter, usize)> {
        let (mut left, mut h) = self.atom()?;
        while self.t.get(self.at).is_some_and(|x| x == "&&") {
            self.at += 1;
            let (right, hr) = self.atom()?;
            h = h.max(hr) + 1;
            if h > MAX_FILTER_DEPTH {
                return Err(FilterError::Depth);
            }
            left = Filter::And(Box::new(left), Box::new(right));
        }
        Ok((left, h))
    }

    fn atom(&mut self) -> Res<(Filter, usize)> {
        let Some(tok) = self.t.get(self.at) else {
            return syntax("the expression ends where an attribute is needed");
        };
        self.at += 1;
        if tok == "(" {
            self.depth += 1;
            if self.depth > MAX_FILTER_DEPTH {
                return Err(FilterError::Depth);
            }
            let (f, h) = self.or()?;
            self.depth -= 1;
            if self.t.get(self.at).is_none_or(|x| x != ")") {
                return syntax("a parenthesis is not closed");
            }
            self.at += 1;
            return Ok((f, h + 1));
        }
        if tok == "!" {
            let Some(name) = self.t.get(self.at) else {
                return syntax("`!` needs an attribute");
            };
            self.at += 1;
            return Ok((Filter::Flag(attribute(name)?, true), 1));
        }
        let name = attribute(tok)?;
        let token = self.t.get(self.at).map(String::as_str);
        if !matches!(token, Some("==" | "!=" | "=~")) {
            return Ok((Filter::Flag(name, false), 1));
        }
        let token = token.unwrap_or_default().to_owned();
        self.at += 1;
        let Some(v) = self.t.get(self.at) else {
            return syntax(format!("the comparison of `{name}` has no value"));
        };
        self.at += 1;
        let value = v.strip_prefix('\u{1}').unwrap_or(v).to_owned();
        // The glob is parsed here, once, and never again for each object it is tried on.
        let op = match token.as_str() {
            "==" => Op::Eq,
            "!=" => Op::Ne,
            _ => Op::Glob(craft_text::glob::Pattern::parse(&value)),
        };
        Ok((Filter::Cmp(name, op, value), 1))
    }
}

fn attribute(name: &str) -> Res<String> {
    let name = name.strip_prefix('@').unwrap_or(name);
    if ATTRIBUTES.contains(&name) {
        Ok(name.to_owned())
    } else {
        Err(FilterError::Attribute(format!(
            "the attribute `{name}` is not read; the filter reads {}",
            ATTRIBUTES.join(", ")
        )))
    }
}
