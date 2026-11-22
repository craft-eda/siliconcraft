//! A parser of the subset of STIL that [`crate::write`] writes, for tests.
//!
//! It is behind the feature `testing`: no flow reads STIL. It reads comments, any layout of
//! white space and the blocks in the order the writer writes them, and refuses everything
//! else with a message that names the token. It also checks that the groups the text gives
//! (`_pi`, `_po`, `_si`, `_so`) are the ones the signals and chains give, and that each
//! `ScanLength` is the number of cells (a `!` before a cell is read as the inversion of the cell
//! before it, and `ScanInversion` gives the inversion of the last cell), so a protocol that the parser accepts is consistent.

use crate::model::{
    Assign, Block, Dir, Protocol, ScanCell, ScanChain, Signal, Timing, Value, Vector,
};
use crate::write::groups;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    /// A bare word: letters, digits, `_` and `.`.
    Word(String),
    /// A quoted name.
    Name(String),
    /// A single-quoted expression.
    Expr(String),
    /// One of `{ } ; = ! # +`.
    Sym(char),
}

fn lex(text: &str) -> Result<Vec<Tok>, String> {
    let cs: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && cs.get(i + 1) == Some(&'/') {
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && cs.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < cs.len() && !(cs[i] == '*' && cs[i + 1] == '/') {
                i += 1;
            }
            if i + 1 >= cs.len() {
                return Err("a comment is not closed".into());
            }
            i += 2;
        } else if c == '"' {
            i += 1;
            let mut s = String::new();
            loop {
                match cs.get(i) {
                    None => return Err("a quoted name is not closed".into()),
                    Some('\\') => {
                        let n = *cs.get(i + 1).ok_or("a quoted name is not closed")?;
                        s.push(n);
                        i += 2;
                    }
                    Some('"') => {
                        i += 1;
                        break;
                    }
                    Some(&c) => {
                        s.push(c);
                        i += 1;
                    }
                }
            }
            out.push(Tok::Name(s));
        } else if c == '\'' {
            i += 1;
            let mut s = String::new();
            while i < cs.len() && cs[i] != '\'' {
                s.push(cs[i]);
                i += 1;
            }
            if i >= cs.len() {
                return Err("a quoted expression is not closed".into());
            }
            i += 1;
            out.push(Tok::Expr(s));
        } else if "{};=!#+".contains(c) {
            out.push(Tok::Sym(c));
            i += 1;
        } else if c.is_alphanumeric() || c == '_' || c == '.' {
            let mut s = String::new();
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_' || cs[i] == '.') {
                s.push(cs[i]);
                i += 1;
            }
            out.push(Tok::Word(s));
        } else {
            return Err(format!(
                "the character `{c}` is not part of the written subset"
            ));
        }
    }
    Ok(out)
}

struct P {
    t: Vec<Tok>,
    at: usize,
}

type R<T> = Result<T, String>;

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.at)
    }

    fn next(&mut self) -> R<Tok> {
        let t = self
            .t
            .get(self.at)
            .cloned()
            .ok_or("the text ends inside a block")?;
        self.at += 1;
        Ok(t)
    }

    fn fail<T>(&self, want: &str) -> R<T> {
        Err(format!(
            "token {}: expected {want}, found {:?}",
            self.at,
            self.peek()
        ))
    }

    fn word(&mut self, w: &str) -> R<()> {
        if self.peek() == Some(&Tok::Word(w.into())) {
            self.at += 1;
            Ok(())
        } else {
            self.fail(&format!("`{w}`"))
        }
    }

    fn sym(&mut self, c: char) -> R<()> {
        if self.peek() == Some(&Tok::Sym(c)) {
            self.at += 1;
            Ok(())
        } else {
            self.fail(&format!("`{c}`"))
        }
    }

    fn is_word(&self, w: &str) -> bool {
        self.peek() == Some(&Tok::Word(w.into()))
    }

    fn name(&mut self) -> R<String> {
        match self.peek() {
            Some(Tok::Name(n)) => {
                let n = n.clone();
                self.at += 1;
                Ok(n)
            }
            _ => self.fail("a quoted name"),
        }
    }

    fn expr(&mut self) -> R<String> {
        match self.peek() {
            Some(Tok::Expr(n)) => {
                let n = n.clone();
                self.at += 1;
                Ok(n)
            }
            _ => self.fail("a quoted expression"),
        }
    }

    fn number(&mut self) -> R<usize> {
        match self.next()? {
            Tok::Word(w) => w.parse().map_err(|_| format!("`{w}` is not a number")),
            t => Err(format!("expected a number, found {t:?}")),
        }
    }
}

/// A time such as `100ns` or `2500ps`, in picoseconds.
fn time(s: &str) -> R<u64> {
    let (n, mul) = if let Some(n) = s.strip_suffix("ns") {
        (n, 1000)
    } else if let Some(n) = s.strip_suffix("ps") {
        (n, 1)
    } else {
        return Err(format!("the time `{s}` has no unit `ns` or `ps`"));
    };
    n.parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(mul))
        .ok_or_else(|| format!("the time `{s}` is not a whole number"))
}

fn assigns(p: &mut P) -> R<Vec<Assign>> {
    p.sym('{')?;
    let mut v = Vec::new();
    while p.peek() != Some(&Tok::Sym('}')) {
        let target = p.name()?;
        p.sym('=')?;
        let value = match p.next()? {
            Tok::Word(w) if w == "0" => Value::Zero,
            Tok::Word(w) if w == "1" => Value::One,
            Tok::Word(w) if w == "P" => Value::Pulse,
            Tok::Sym('#') => Value::Scan,
            t => return Err(format!("`{t:?}` is not a value of the written subset")),
        };
        p.sym(';')?;
        v.push(Assign { target, value });
    }
    p.sym('}')?;
    Ok(v)
}

fn blocks(p: &mut P, section: &str, table: &str) -> R<Vec<Block>> {
    p.word(section)?;
    p.sym('{')?;
    let mut out = Vec::new();
    while p.peek() != Some(&Tok::Sym('}')) {
        let name = p.name()?;
        p.sym('{')?;
        p.word("W")?;
        let t = p.name()?;
        if t != table {
            return Err(format!(
                "block `{name}` uses the waveform table `{t}`, the protocol has `{table}`"
            ));
        }
        p.sym(';')?;
        let mut condition = Vec::new();
        let mut vectors = Vec::new();
        while p.peek() != Some(&Tok::Sym('}')) {
            if p.is_word("C") {
                p.at += 1;
                condition = assigns(p)?;
            } else if p.is_word("V") {
                p.at += 1;
                vectors.push(Vector {
                    shift: false,
                    assigns: assigns(p)?,
                });
            } else if p.is_word("Shift") {
                p.at += 1;
                p.sym('{')?;
                p.word("V")?;
                let a = assigns(p)?;
                p.sym('}')?;
                vectors.push(Vector {
                    shift: true,
                    assigns: a,
                });
            } else {
                return p.fail("`C`, `V` or `Shift`");
            }
        }
        p.sym('}')?;
        out.push(Block {
            name,
            condition,
            vectors,
        });
    }
    p.sym('}')?;
    Ok(out)
}

fn group_members(e: &str) -> R<Vec<String>> {
    let t = lex(e)?;
    let mut out = Vec::new();
    let mut it = t.into_iter();
    loop {
        match it.next() {
            Some(Tok::Name(n)) => out.push(n),
            t => return Err(format!("a group expression has {t:?} where a name belongs")),
        }
        match it.next() {
            None => return Ok(out),
            Some(Tok::Sym('+')) => {}
            t => return Err(format!("a group expression has {t:?} where `+` belongs")),
        }
    }
}

type Events = Vec<(char, Vec<(u64, char)>)>;

fn waveform_entry(p: &mut P) -> R<Events> {
    p.sym('{')?;
    let mut out = Vec::new();
    while p.peek() != Some(&Tok::Sym('}')) {
        let ch = match p.next()? {
            Tok::Word(w) if w.chars().count() == 1 => w.chars().next().unwrap_or('?'),
            t => return Err(format!("{t:?} is not a waveform character")),
        };
        p.sym('{')?;
        let mut ev = Vec::new();
        while p.peek() != Some(&Tok::Sym('}')) {
            let at = time(&p.expr()?)?;
            let e = match p.next()? {
                Tok::Word(w) if w.chars().count() == 1 => w.chars().next().unwrap_or('?'),
                t => return Err(format!("{t:?} is not an event")),
            };
            p.sym(';')?;
            ev.push((at, e));
        }
        p.sym('}')?;
        out.push((ch, ev));
    }
    p.sym('}')?;
    Ok(out)
}

/// Parses the STIL text `text`.
///
/// # Errors
/// What is outside the written subset or inconsistent, in words.
#[allow(
    clippy::too_many_lines,
    reason = "the sections in the order they are written"
)]
pub fn parse(text: &str) -> Result<Protocol, String> {
    let mut p = P {
        t: lex(text)?,
        at: 0,
    };
    p.word("STIL")?;
    p.word("1.0")?;
    p.sym('{')?;
    p.word("Design")?;
    p.word("2005")?;
    p.sym(';')?;
    p.sym('}')?;

    p.word("Header")?;
    p.sym('{')?;
    p.word("Title")?;
    let title = p.name()?;
    p.sym(';')?;
    p.sym('}')?;

    p.word("Signals")?;
    p.sym('{')?;
    let mut signals = Vec::new();
    while p.peek() != Some(&Tok::Sym('}')) {
        let name = p.name()?;
        let dir = match p.next()? {
            Tok::Word(w) if w == "In" => Dir::In,
            Tok::Word(w) if w == "Out" => Dir::Out,
            Tok::Word(w) if w == "InOut" => Dir::InOut,
            t => return Err(format!("{t:?} is not a signal direction")),
        };
        p.sym(';')?;
        signals.push(Signal { name, dir });
    }
    p.sym('}')?;

    let mut given: Vec<(String, Vec<String>)> = Vec::new();
    if p.is_word("SignalGroups") {
        p.at += 1;
        p.sym('{')?;
        while p.peek() != Some(&Tok::Sym('}')) {
            let n = p.name()?;
            p.sym('=')?;
            let e = p.expr()?;
            p.sym(';')?;
            given.push((n, group_members(&e)?));
        }
        p.sym('}')?;
    }

    p.word("Timing")?;
    p.sym('{')?;
    p.word("WaveformTable")?;
    let table = p.name()?;
    p.sym('{')?;
    p.word("Period")?;
    let period_ps = time(&p.expr()?)?;
    p.sym(';')?;
    p.word("Waveforms")?;
    p.sym('{')?;
    let mut pi_ok = false;
    let mut strobe = None;
    let mut clocks = Vec::new();
    let mut edges: Option<(u64, u64)> = None;
    while p.peek() != Some(&Tok::Sym('}')) {
        let target = p.name()?;
        let ev = waveform_entry(&mut p)?;
        match target.as_str() {
            "_pi" => {
                pi_ok = ev == [('0', vec![(0, 'D')]), ('1', vec![(0, 'U')])];
                if !pi_ok {
                    return Err("the waveforms of `_pi` are not `0` = D and `1` = U".into());
                }
            }
            "_po" => {
                let s = match ev.get(1) {
                    Some((_, e)) if e.len() == 2 => e[1].0,
                    _ => return Err("the waveforms of `_po` are not `X`, `L` and `H`".into()),
                };
                let want = vec![
                    ('X', vec![(0, 'X')]),
                    ('L', vec![(0, 'X'), (s, 'L')]),
                    ('H', vec![(0, 'X'), (s, 'H')]),
                ];
                if ev != want {
                    return Err("the waveforms of `_po` are not `X`, `L` and `H`".into());
                }
                strobe = Some(s);
            }
            _ => {
                let (r, f) = match ev.as_slice() {
                    [('P', e)]
                        if e.len() == 3 && e[0] == (0, 'D') && e[1].1 == 'U' && e[2].1 == 'D' =>
                    {
                        (e[1].0, e[2].0)
                    }
                    _ => {
                        return Err(format!(
                            "the waveform of the clock `{target}` is not a pulse `P` = D U D"
                        ));
                    }
                };
                if let Some(e) = edges
                    && e != (r, f)
                {
                    return Err("the clocks do not pulse at the same times".into());
                }
                edges = Some((r, f));
                clocks.push(target);
            }
        }
    }
    p.sym('}')?;
    p.sym('}')?;
    p.sym('}')?;
    if !pi_ok {
        return Err("the timing has no waveforms of `_pi`".into());
    }
    let strobe_ps = strobe.ok_or("the timing has no waveforms of `_po`")?;
    let (rise_ps, fall_ps) = edges.unwrap_or((0, 0));

    let mut chains = Vec::new();
    if p.is_word("ScanStructures") {
        p.at += 1;
        p.sym('{')?;
        while p.peek() != Some(&Tok::Sym('}')) {
            p.word("ScanChain")?;
            let name = p.name()?;
            p.sym('{')?;
            p.word("ScanLength")?;
            let length = p.number()?;
            p.sym(';')?;
            p.word("ScanIn")?;
            let scan_in = p.name()?;
            p.sym(';')?;
            p.word("ScanOut")?;
            let scan_out = p.name()?;
            p.sym(';')?;
            p.word("ScanInversion")?;
            let inversion = match p.number()? {
                0 => false,
                1 => true,
                n => return Err(format!("ScanInversion {n} is not 0 or 1")),
            };
            p.sym(';')?;
            p.word("ScanEnable")?;
            let scan_enable = p.name()?;
            p.sym(';')?;
            let mut master_clocks = Vec::new();
            while p.is_word("ScanMasterClock") {
                p.at += 1;
                master_clocks.push(p.name()?);
                p.sym(';')?;
            }
            p.word("ScanCells")?;
            // A `!` is inverted data between the cell before and the cell: it says the cell
            // before it has an inverted output. The inversion of the last cell is what is left
            // of `ScanInversion`.
            let mut cells: Vec<ScanCell> = Vec::new();
            while p.peek() != Some(&Tok::Sym(';')) {
                let mark = p.peek() == Some(&Tok::Sym('!'));
                if mark {
                    p.at += 1;
                }
                match cells.last_mut() {
                    Some(before) => before.inverted = mark,
                    None if mark => {
                        return Err(format!(
                            "chain `{name}`: a `!` on the first cell (inversion between the scan in and the first cell) is outside the written subset"
                        ));
                    }
                    None => {}
                }
                cells.push(ScanCell {
                    name: p.name()?,
                    inverted: false,
                });
            }
            let before_last = cells.iter().fold(false, |a, x| a ^ x.inverted);
            if let Some(last) = cells.last_mut() {
                last.inverted = inversion ^ before_last;
            } else if inversion {
                return Err(format!("chain `{name}` has no cells and ScanInversion 1"));
            }
            p.sym(';')?;
            p.sym('}')?;
            if cells.len() != length {
                return Err(format!(
                    "chain `{name}` has ScanLength {length} and {} cells",
                    cells.len()
                ));
            }
            chains.push(ScanChain {
                name,
                scan_in,
                scan_out,
                scan_enable,
                master_clocks,
                cells,
            });
        }
        p.sym('}')?;
    }

    let procedures = if p.is_word("Procedures") {
        blocks(&mut p, "Procedures", &table)?
    } else {
        Vec::new()
    };
    let macros = if p.is_word("MacroDefs") {
        blocks(&mut p, "MacroDefs", &table)?
    } else {
        Vec::new()
    };
    if p.peek().is_some() {
        return p.fail("the end of the text");
    }

    let proto = Protocol {
        title,
        signals,
        timing: Timing {
            table,
            period_ps,
            strobe_ps,
            rise_ps,
            fall_ps,
            clocks,
        },
        chains,
        macros,
        procedures,
    };
    let want = groups(&proto);
    let same = want.len() == given.len()
        && want.iter().zip(&given).all(|((n, m), (gn, gm))| {
            let mut gm = gm.clone();
            gm.sort();
            *n == gn && *m == gm
        });
    if !same {
        return Err(
            "the signal groups are not the inputs, outputs, scan ins and scan outs of the signals and chains"
                .into(),
        );
    }
    Ok(proto.canonical())
}
