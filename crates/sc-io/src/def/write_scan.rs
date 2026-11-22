//! The `SCANCHAINS` entries of the DEF writer (LEF/DEF 5.8 p606 to p611).
//!
//! One entry per chain in the order given, the groups in the order `PARTITION`,
//! `COMMONSCANPINS`, `START`, `FLOATING`, `ORDERED` (each list in order), `STOP`, and one
//! element per line. Writing and reading the entries gives the same structs; the text is the
//! same for DEF 5.8 and 6.0.

use std::fmt::Write as _;

use super::{Once, Pos, R, escape, master_pin};
use crate::codes::DEF0223;
use crate::def::model::{DefScanChain, ScanChains, ScanItem};

/// The entries of the section, `None` or no chain gives none.
pub(super) fn entries(scan: Option<&ScanChains>) -> R<Vec<String>> {
    let Some(scan) = scan else {
        return Ok(Vec::new());
    };
    let mut names = Once::with_code(DEF0223);
    let mut out = Vec::with_capacity(scan.chains.len());
    for c in &scan.chains {
        names.add("scan chain", &c.name)?;
        out.push(chain(c)?);
    }
    Ok(out)
}

fn chain(c: &DefScanChain) -> R<String> {
    let mut s = format!(" - {}", escape(&c.name, "scan chain", Pos::Plain)?);
    if let Some((part, maxbits)) = &c.partition {
        let _ = write!(
            s,
            "\n   + PARTITION {}",
            escape(part, "partition", Pos::Plain)?
        );
        if let Some(n) = maxbits {
            let _ = write!(s, " MAXBITS {n}");
        }
    }
    if let Some((i, o)) = &c.common {
        s.push_str("\n   + COMMONSCANPINS");
        if let Some(pin) = i {
            let _ = write!(s, " ( IN {} )", master_pin(pin)?);
        }
        if let Some(pin) = o {
            let _ = write!(s, " ( OUT {} )", master_pin(pin)?);
        }
    }
    end(&mut s, "START", &c.start)?;
    if !c.floating.is_empty() {
        s.push_str("\n   + FLOATING");
        items(&mut s, &c.floating)?;
    }
    for list in &c.ordered {
        s.push_str("\n   + ORDERED");
        items(&mut s, list)?;
    }
    end(&mut s, "STOP", &c.stop)?;
    s.push_str(" ;");
    Ok(s)
}

/// `START` or `STOP`: a component (or the word `PIN`) and a pin.
fn end(s: &mut String, kw: &str, (comp, pin): &(String, Option<String>)) -> R<()> {
    // `PIN` is the word for an I/O pin, so it is not escaped.
    let _ = write!(
        s,
        "\n   + {kw} {}",
        escape(comp, "scan chain end", Pos::Plain)?
    );
    if let Some(p) = pin {
        let _ = write!(s, " {}", master_pin(p)?);
    }
    Ok(())
}

fn items(s: &mut String, list: &[ScanItem]) -> R<()> {
    for it in list {
        let _ = write!(
            s,
            "\n     {}",
            escape(&it.comp, "scan chain component", Pos::Comp)?
        );
        if let Some(p) = &it.in_pin {
            let _ = write!(s, " ( IN {} )", master_pin(p)?);
        }
        if let Some(p) = &it.out_pin {
            let _ = write!(s, " ( OUT {} )", master_pin(p)?);
        }
        if let Some(n) = it.bits {
            let _ = write!(s, " ( BITS {n} )");
        }
    }
    Ok(())
}
