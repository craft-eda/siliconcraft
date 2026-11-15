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
        PinKind::InOutPort | PinKind::CellInOut => "inout",
    }
}

/// A parsed filter expression.
#[derive(Debug, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// `==`.
    Eq,
    /// `!=`.
    Ne,
    /// `=~`: the value is a glob.
    Glob,
}

/// The attributes a filter can read.
pub const ATTRIBUTES: [&str; 4] = ["pin_direction", "is_sequential", "full_name", "name"];

/// Parses a filter expression.
///
/// # Errors
/// The message of what is wrong: a character, a missing value, an attribute that is not read.
pub fn parse_filter(text: &str) -> Result<Filter, String> {
    let toks = tokens(text)?;
    let mut at = 0;
    let f = or(&toks, &mut at)?;
    if at != toks.len() {
        return Err(format!("`{}` follows the expression", toks[at]));
    }
    Ok(f)
}

fn tokens(text: &str) -> Result<Vec<String>, String> {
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
                .ok_or_else(|| "a quote is not closed".to_owned())?;
            out.push(format!(
                "\u{1}{}",
                cs[i + 1..i + 1 + end].iter().collect::<String>()
            ));
            i += end + 2;
        } else if matches!(c, '=' | '&' | '|') {
            return Err(format!("`{c}` is not an operator of the filter"));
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
        return Err("the expression is empty".to_owned());
    }
    Ok(out)
}

fn or(t: &[String], at: &mut usize) -> Result<Filter, String> {
    let mut left = and(t, at)?;
    while t.get(*at).is_some_and(|x| x == "||") {
        *at += 1;
        left = Filter::Or(Box::new(left), Box::new(and(t, at)?));
    }
    Ok(left)
}

fn and(t: &[String], at: &mut usize) -> Result<Filter, String> {
    let mut left = atom(t, at)?;
    while t.get(*at).is_some_and(|x| x == "&&") {
        *at += 1;
        left = Filter::And(Box::new(left), Box::new(atom(t, at)?));
    }
    Ok(left)
}

fn attribute(name: &str) -> Result<String, String> {
    let name = name.strip_prefix('@').unwrap_or(name);
    if ATTRIBUTES.contains(&name) {
        Ok(name.to_owned())
    } else {
        Err(format!(
            "the attribute `{name}` is not read; the filter reads {}",
            ATTRIBUTES.join(", ")
        ))
    }
}

fn atom(t: &[String], at: &mut usize) -> Result<Filter, String> {
    let Some(tok) = t.get(*at) else {
        return Err("the expression ends where an attribute is needed".to_owned());
    };
    *at += 1;
    if tok == "(" {
        let f = or(t, at)?;
        if t.get(*at).is_none_or(|x| x != ")") {
            return Err("a parenthesis is not closed".to_owned());
        }
        *at += 1;
        return Ok(f);
    }
    if tok == "!" {
        let Some(name) = t.get(*at) else {
            return Err("`!` needs an attribute".to_owned());
        };
        *at += 1;
        return Ok(Filter::Flag(attribute(name)?, true));
    }
    let name = attribute(tok)?;
    let op = match t.get(*at).map(String::as_str) {
        Some("==") => Op::Eq,
        Some("!=") => Op::Ne,
        Some("=~") => Op::Glob,
        _ => return Ok(Filter::Flag(name, false)),
    };
    *at += 1;
    let Some(v) = t.get(*at) else {
        return Err(format!("the comparison of `{name}` has no value"));
    };
    *at += 1;
    Ok(Filter::Cmp(
        name,
        op,
        v.strip_prefix('\u{1}').unwrap_or(v).to_owned(),
    ))
}
