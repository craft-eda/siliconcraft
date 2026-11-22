//! The `SCANCHAINS` section (LEF/DEF 5.8 p606 to p611, 6.0 p602).
//!
//! An entry is `- name` and `+` groups in any order: `PARTITION`, `COMMONSCANPINS`, `START`,
//! `FLOATING`, `ORDERED` (any number) and `STOP`; DEF 6.0 adds `PROPERTY` (on the chain and
//! after `ORDERED`) and `NAME` (after `ORDERED`), which are ignored with a note. The groups
//! end at the next `+`, so the components of an `ORDERED` list may follow its `NAME` and
//! `PROPERTY`. The first problem of an entry drops the entry. Nothing here allocates from a
//! count of the file.

use super::{Bad, Cur, Flow, Reader, bad, dup, short};
use crate::codes::{DEF0017, DEF0018};
use crate::coverage::Support;
use crate::def::constructs;
use crate::def::model::{DefScanChain, ScanItem};
use crate::def::scan::Tok;
use crate::{Span, Spanned};

/// A `( IN pin )`, `( OUT pin )` or `( BITS n )` group.
enum Paren {
    In(String),
    Out(String),
    Bits(u32),
}

/// The groups of an entry while they are read.
#[derive(Default)]
struct Parts {
    partition: Option<(String, Option<u32>)>,
    common: Option<(Option<String>, Option<String>)>,
    start: Option<(String, Option<String>)>,
    floating: Option<Vec<ScanItem>>,
    ordered: Vec<Vec<ScanItem>>,
    stop: Option<(String, Option<String>)>,
}

/// The keywords that start a `+` group.
const GROUPS: &[&str] = &[
    "PARTITION",
    "COMMONSCANPINS",
    "START",
    "FLOATING",
    "ORDERED",
    "STOP",
    "PROPERTY",
    "NAME",
];

impl Reader<'_> {
    /// One entry of `SCANCHAINS`, after its `-`.
    pub(super) fn scan_chain(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let mut c = Cur::new(self.src, &toks, span);
        let r = c
            .name("a scan chain name")
            .and_then(|name| self.scan_parts(&mut c, &name, span).map(|p| (name, p)));
        let Some((name, p)) = self.entry(r) else {
            return Ok(());
        };
        if !self.scan_names.insert(name.value.clone()) {
            self.report(Bad {
                code: DEF0018,
                why: format!(
                    "scan chain `{}` is given twice",
                    short(name.value.as_bytes())
                ),
                span: name.span,
            });
            return Ok(());
        }
        let (Some(start), Some(stop)) = (p.start, p.stop) else {
            // `scan_parts` reports a missing end.
            return Ok(());
        };
        self.scan.get_or_insert_with(Vec::new).push(DefScanChain {
            name: name.value,
            partition: p.partition,
            common: p.common,
            start,
            floating: p.floating.unwrap_or_default(),
            ordered: p.ordered,
            stop,
        });
        Ok(())
    }

    fn scan_parts(
        &mut self,
        c: &mut Cur<'_>,
        name: &Spanned<String>,
        span: Span,
    ) -> Result<Parts, Bad> {
        let mut p = Parts::default();
        // Components after `NAME` and `PROPERTY` still belong to the last `ORDERED`.
        let mut in_ordered = false;
        while let Some(t) = c.next() {
            if !c.is(t, "+") {
                return Err(bad(
                    format!("expected `+`, found `{}`", short(c.text(t))),
                    c.span_from(t),
                ));
            }
            let kt = c.word("a scan chain keyword")?;
            let kw = String::from_utf8_lossy(c.text(kt)).into_owned();
            let kspan = kt.span();
            if constructs::find("SCANCHAINS", &kw).is_none() {
                return Err(unknown(&kw, kspan));
            }
            if !GROUPS.contains(&kw.as_str()) {
                return Err(bad(
                    format!(
                        "`{}` does not start a `+` group of a scan chain",
                        short(kw.as_bytes())
                    ),
                    kspan,
                ));
            }
            self.classify("SCANCHAINS", &kw, kspan);
            match kw.as_str() {
                "PARTITION" => {
                    let part = self.scan_partition(c)?;
                    if p.partition.replace(part).is_some() {
                        return Err(dup("`PARTITION` is given twice in a scan chain", kspan));
                    }
                    in_ordered = false;
                }
                "COMMONSCANPINS" => {
                    let common = self.scan_common(c)?;
                    if p.common.replace(common).is_some() {
                        return Err(dup(
                            "`COMMONSCANPINS` is given twice in a scan chain",
                            kspan,
                        ));
                    }
                    in_ordered = false;
                }
                "START" | "STOP" => {
                    let end = self.scan_end(c)?;
                    let slot = if kw == "START" {
                        &mut p.start
                    } else {
                        &mut p.stop
                    };
                    if slot.replace(end).is_some() {
                        return Err(dup(format!("`{kw}` is given twice in a scan chain"), kspan));
                    }
                    in_ordered = false;
                }
                "FLOATING" => {
                    let items = self.scan_items(c)?;
                    if items.is_empty() {
                        return Err(bad("`FLOATING` needs at least one component", kspan));
                    }
                    if p.floating.replace(items).is_some() {
                        return Err(dup("`FLOATING` is given twice in a scan chain", kspan));
                    }
                    in_ordered = false;
                }
                "ORDERED" => {
                    in_ordered = true;
                    let items = self.scan_items(c)?;
                    p.ordered.push(items);
                }
                "PROPERTY" => {
                    c.word("a property name")?;
                    c.next()
                        .ok_or_else(|| bad("expected a property value", c.end_span()))?;
                    if in_ordered {
                        let items = self.scan_items(c)?;
                        if let Some(l) = p.ordered.last_mut() {
                            l.extend(items);
                        }
                    }
                }
                _ => {
                    // NAME
                    if !in_ordered {
                        return Err(bad("`NAME` belongs to an `ORDERED` list", kspan));
                    }
                    c.name("an ordered list name")?;
                    let items = self.scan_items(c)?;
                    if let Some(l) = p.ordered.last_mut() {
                        l.extend(items);
                    }
                }
            }
        }
        check_ends(&p, name, span)?;
        Ok(p)
    }

    /// `partitionName [MAXBITS n]` of `PARTITION`.
    fn scan_partition(&mut self, c: &mut Cur<'_>) -> Result<(String, Option<u32>), Bad> {
        let part = c.name("a partition name")?;
        let mut maxbits = None;
        if c.at("MAXBITS") {
            let mt = c.word("MAXBITS")?;
            self.classify("SCANCHAINS", "MAXBITS", mt.span());
            maxbits = Some(c.uint("MAXBITS")?);
        }
        Ok((part.value, maxbits))
    }

    /// `[( IN pin )] [( OUT pin )]` of `COMMONSCANPINS`.
    fn scan_common(&mut self, c: &mut Cur<'_>) -> Result<(Option<String>, Option<String>), Bad> {
        let (mut i, mut o) = (None, None);
        while c.at("(") {
            match self.scan_paren(c, false)? {
                (Paren::In(pin), at) => set_once(&mut i, pin, "IN", at)?,
                (Paren::Out(pin), at) => set_once(&mut o, pin, "OUT", at)?,
                (Paren::Bits(_), at) => {
                    return Err(bad("`BITS` cannot stand in `COMMONSCANPINS`", at));
                }
            }
        }
        Ok((i, o))
    }

    /// `{comp | PIN} [pin]` of `START` and `STOP`.
    fn scan_end(&mut self, c: &mut Cur<'_>) -> Result<(String, Option<String>), Bad> {
        let comp = c.name("a component name or `PIN`")?;
        if comp.value == "PIN" {
            self.meet("SCANCHAINS", "PIN");
        }
        let pin = if c.peek().is_some_and(|t| !c.is(t, "+")) {
            Some(c.name("a pin name")?.value)
        } else {
            None
        };
        Ok((comp.value, pin))
    }

    /// The elements of a `FLOATING` or `ORDERED` list, up to the next `+`.
    fn scan_items(&mut self, c: &mut Cur<'_>) -> Result<Vec<ScanItem>, Bad> {
        let mut items = Vec::new();
        while let Some(t) = c.peek() {
            if c.is(t, "+") {
                break;
            }
            if c.is(t, "(") || c.is(t, ")") {
                return Err(bad(
                    format!("expected a component name, found `{}`", short(c.text(t))),
                    t.span(),
                ));
            }
            let comp = c.name("a component name")?.value;
            let (mut in_pin, mut out_pin, mut bits) = (None, None, None);
            while c.at("(") {
                match self.scan_paren(c, true)? {
                    (Paren::In(pin), at) => set_once(&mut in_pin, pin, "IN", at)?,
                    (Paren::Out(pin), at) => set_once(&mut out_pin, pin, "OUT", at)?,
                    (Paren::Bits(n), at) => set_once(&mut bits, n, "BITS", at)?,
                }
            }
            items.push(ScanItem {
                comp,
                in_pin,
                out_pin,
                bits,
            });
        }
        Ok(items)
    }

    /// `( IN pin )`, `( OUT pin )` or, when `bits`, `( BITS n )`; also returns the span of the
    /// keyword.
    fn scan_paren(&mut self, c: &mut Cur<'_>, bits: bool) -> Result<(Paren, Span), Bad> {
        c.expect("(")?;
        let kt = c.word("`IN`, `OUT` or `BITS`")?;
        let kw = String::from_utf8_lossy(c.text(kt)).into_owned();
        let at = kt.span();
        match constructs::find("SCANCHAINS", &kw).map(|r| r.support) {
            None => return Err(unknown(&kw, at)),
            Some(Support::Supported)
                if matches!(kw.as_str(), "IN" | "OUT") || (bits && kw == "BITS") => {}
            Some(_) => {
                return Err(bad(
                    format!(
                        "`{}` cannot stand in parentheses here",
                        short(kw.as_bytes())
                    ),
                    at,
                ));
            }
        }
        self.classify("SCANCHAINS", &kw, at);
        let v = match kw.as_str() {
            "IN" => Paren::In(c.name("a pin name")?.value),
            "OUT" => Paren::Out(c.name("a pin name")?.value),
            _ => Paren::Bits(c.uint("BITS")?),
        };
        c.expect(")")?;
        Ok((v, at))
    }
}

/// `START` and `STOP` are required (LEF/DEF 5.8 p609).
fn check_ends(p: &Parts, name: &Spanned<String>, span: Span) -> Result<(), Bad> {
    let missing = |what: &str| {
        bad(
            format!(
                "scan chain `{}` has no `+ {what}`",
                short(name.value.as_bytes())
            ),
            span,
        )
    };
    if p.start.is_none() {
        return Err(missing("START"));
    }
    if p.stop.is_none() {
        return Err(missing("STOP"));
    }
    Ok(())
}

/// Stores a value that may be given once.
fn set_once<T>(slot: &mut Option<T>, v: T, what: &str, at: Span) -> Result<(), Bad> {
    if slot.replace(v).is_some() {
        return Err(dup(format!("`{what}` is given twice in one element"), at));
    }
    Ok(())
}

/// A keyword that is in no version of the reference.
fn unknown(kw: &str, span: Span) -> Bad {
    Bad {
        code: DEF0017,
        why: format!("unknown keyword `{}` in `SCANCHAINS`", short(kw.as_bytes())),
        span,
    }
}
