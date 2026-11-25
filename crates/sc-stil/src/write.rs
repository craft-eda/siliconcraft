//! The STIL writer.
//!
//! The text is canonical: the same [`Protocol`] gives the same bytes, and two protocols that
//! differ only in the order of signals, chains, blocks or assignments give the same bytes
//! ([`Protocol::canonical`]). Every name is a quoted name; a `"` or `\` in a name is escaped
//! with a backslash. A time is written exactly, in `ns` when it is a whole number of
//! nanoseconds and in `ps` otherwise. Nothing depends on a clock, a hash order or a thread.
//!
//! # Standards
//!
//! Each block below names the standard it follows. IEEE Std 1450-1999 is the base. The
//! statements marked 1450.1 come from IEEE Std 1450.1-2005, the extension for semiconductor
//! design environments. No clause numbers are given: the standard text was not available when
//! this writer was made, so each block names the statement and the standard only. The names
//! `test_setup` and `load_unload` are the usual names ATPG tools look for; STIL itself lets a
//! procedure or macro have any name.
//!
//! | Written | Standard |
//! |---|---|
//! | `STIL 1.0` version statement | 1450-1999 |
//! | `{ Design 2005; }` after it | 1450.1 |
//! | `Header`, `Title` | 1450-1999 |
//! | `Signals` with `In`, `Out`, `InOut` | 1450-1999 |
//! | `SignalGroups` | 1450-1999 |
//! | `Timing`, `WaveformTable`, `Period`, `Waveforms`, the events `D U X L H` | 1450-1999 |
//! | `ScanStructures`, `ScanChain`, `ScanLength`, `ScanIn`, `ScanOut`, `ScanInversion`, `ScanMasterClock`, `ScanCells` with `!` | 1450-1999 |
//! | `ScanEnable` in a `ScanChain` | 1450.1 |
//! | `MacroDefs`, `Procedures`, `W`, `C`, `V`, `Shift` | 1450-1999 |
//!
//! # Inversion on a chain
//!
//! In `ScanStructures` of IEEE Std 1450-1999, a `!` before a cell name in `ScanCells` says the
//! scan data is inverted between the cell before it (the scan in, for the first cell) and that
//! cell. `ScanInversion` of the chain says whether the data is inverted between the scan in and
//! the scan out. [`crate::ScanCell::inverted`] says the scan out of that cell is the complement
//! of its state, [`crate::ScanCell::input_inverted`] that its state is the complement of its scan
//! in. So the `!` on a cell is the parity of the inversion behind the state of the cell before
//! (none for the first cell) and the inversion in front of its own state, and `ScanInversion` is
//! the parity of all inversions on the chain: 0 or 1. The inversion behind the state of the last
//! cell shows only in `ScanInversion`.
//!
//! # Capture procedures
//!
//! A `capture_<clock>` procedure forces the group `_pi`, compares the group `_po`, then pulses
//! the clock with the scan enable inactive and the held ports at their capture values. The
//! names `_pi` and `_po` are a convention of the written subset (the groups of all inputs and
//! all outputs), not keywords of the standard.
//!
//! No `Pattern` block is written: the protocol is the hand-off to a tool that makes patterns.

use std::fmt::Write as _;

use crate::model::{Assign, Block, Dir, Protocol, ScanChain, Signal, Value, Vector};

/// A quoted name.
fn q(name: &str) -> String {
    let mut s = String::with_capacity(name.len() + 2);
    s.push('"');
    for c in name.chars() {
        if c == '"' || c == '\\' {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('"');
    s
}

/// A time in picoseconds as a STIL time: `ns` when exact, else `ps`.
fn time(ps: u64) -> String {
    if ps.is_multiple_of(1000) {
        format!("{}ns", ps / 1000)
    } else {
        format!("{ps}ps")
    }
}

fn value(v: Value) -> char {
    match v {
        Value::Zero => '0',
        Value::One => '1',
        Value::Pulse => 'P',
        Value::Scan => '#',
    }
}

/// The group expression of `names`, for example `'"a" + "b"'`.
fn expr(names: &[&str]) -> String {
    let parts: Vec<String> = names.iter().map(|n| q(n)).collect();
    format!("'{}'", parts.join(" + "))
}

/// `Signals`: 1450-1999.
fn signals(out: &mut String, p: &Protocol) {
    out.push_str("Signals {\n");
    let mut list: Vec<&Signal> = p.signals.iter().collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    for s in list {
        let d = match s.dir {
            Dir::In => "In",
            Dir::Out => "Out",
            Dir::InOut => "InOut",
        };
        let _ = writeln!(out, "    {} {d};", q(&s.name));
    }
    out.push_str("}\n\n");
}

/// The members of the groups, sorted: `_pi` the inputs, `_po` the outputs, `_si` the scan ins
/// and `_so` the scan outs (empty groups are left out).
#[must_use]
pub fn groups(p: &Protocol) -> Vec<(&'static str, Vec<String>)> {
    let sel = |f: &dyn Fn(Dir) -> bool| -> Vec<String> {
        p.signals
            .iter()
            .filter(|s| f(s.dir))
            .map(|s| s.name.clone())
            .collect()
    };
    let uniq = |mut v: Vec<String>| {
        v.sort();
        v.dedup();
        v
    };
    let mut g = vec![
        ("_pi", sel(&|d| d != Dir::Out)),
        ("_po", sel(&|d| d != Dir::In)),
        (
            "_si",
            uniq(p.chains.iter().map(|c| c.scan_in.clone()).collect()),
        ),
        (
            "_so",
            uniq(p.chains.iter().map(|c| c.scan_out.clone()).collect()),
        ),
    ];
    for (_, v) in &mut g {
        v.sort();
    }
    g.retain(|(_, v)| !v.is_empty());
    g
}

/// `SignalGroups`: 1450-1999.
fn signal_groups(out: &mut String, p: &Protocol) {
    let g = groups(p);
    if g.is_empty() {
        return;
    }
    out.push_str("SignalGroups {\n");
    for (name, members) in &g {
        let m: Vec<&str> = members.iter().map(String::as_str).collect();
        let _ = writeln!(out, "    {} = {};", q(name), expr(&m));
    }
    out.push_str("}\n\n");
}

/// `Timing` with one `WaveformTable`: 1450-1999. The inputs change at time 0 (`D` drives 0,
/// `U` drives 1), the outputs are not compared before the strobe (`X`) and are then compared
/// (`L` expects 0, `H` expects 1), and a clock signal returns to 0 after its pulse.
fn timing(out: &mut String, p: &Protocol) {
    let t = &p.timing;
    let _ = writeln!(out, "Timing {{\n    WaveformTable {} {{", q(&t.table));
    let _ = writeln!(out, "        Period '{}';", time(t.period_ps));
    out.push_str("        Waveforms {\n");
    let _ = writeln!(
        out,
        "            \"_pi\" {{ 0 {{ '0ns' D; }} 1 {{ '0ns' U; }} }}"
    );
    let s = time(t.strobe_ps);
    let _ = writeln!(
        out,
        "            \"_po\" {{ X {{ '0ns' X; }} L {{ '0ns' X; '{s}' L; }} H {{ '0ns' X; '{s}' H; }} }}"
    );
    let mut clocks: Vec<&String> = t.clocks.iter().collect();
    clocks.sort();
    for c in clocks {
        let _ = writeln!(
            out,
            "            {} {{ P {{ '0ns' D; '{}' U; '{}' D; }} }}",
            q(c),
            time(t.rise_ps),
            time(t.fall_ps)
        );
    }
    out.push_str("        }\n    }\n}\n\n");
}

/// `ScanStructures`: 1450-1999, except `ScanEnable`, which is 1450.1. A `!` before a cell in
/// `ScanCells` is inverted data between the cell before it and that cell; `ScanInversion` is
/// the inversion between scan in and scan out (see the module documentation).
fn scan_structures(out: &mut String, chains: &[&ScanChain]) {
    if chains.is_empty() {
        return;
    }
    out.push_str("ScanStructures {\n");
    for c in chains {
        let _ = writeln!(out, "    ScanChain {} {{", q(&c.name));
        let _ = writeln!(out, "        ScanLength {};", c.cells.len());
        let _ = writeln!(out, "        ScanIn {};", q(&c.scan_in));
        let _ = writeln!(out, "        ScanOut {};", q(&c.scan_out));
        let parity = c
            .cells
            .iter()
            .fold(false, |a, x| a ^ x.inverted ^ x.input_inverted);
        let _ = writeln!(out, "        ScanInversion {};", u8::from(parity));
        let _ = writeln!(out, "        ScanEnable {};", q(&c.scan_enable));
        let mut mc: Vec<&String> = c.master_clocks.iter().collect();
        mc.sort();
        for m in mc {
            let _ = writeln!(out, "        ScanMasterClock {};", q(m));
        }
        // A `!` marks inverted data between the cell before and this cell: behind the state of
        // the cell before, or in front of the state of this cell.
        let cells: Vec<String> = c
            .cells
            .iter()
            .enumerate()
            .map(|(k, x)| {
                let mark = (k > 0 && c.cells[k - 1].inverted) != x.input_inverted;
                format!("{}{}", if mark { "!" } else { "" }, q(&x.name))
            })
            .collect();
        let _ = writeln!(out, "        ScanCells {};", cells.join(" "));
        out.push_str("    }\n");
    }
    out.push_str("}\n\n");
}

fn assigns(out: &mut String, indent: &str, v: &[Assign]) {
    let mut v = v.to_vec();
    v.sort();
    for a in &v {
        let _ = writeln!(out, "{indent}{} = {};", q(&a.target), value(a.value));
    }
}

fn vector(out: &mut String, indent: &str, v: &Vector) {
    if v.shift {
        let _ = writeln!(out, "{indent}Shift {{");
        let _ = writeln!(out, "{indent}    V {{");
        assigns(out, &format!("{indent}        "), &v.assigns);
        let _ = writeln!(out, "{indent}    }}");
        let _ = writeln!(out, "{indent}}}");
    } else {
        let _ = writeln!(out, "{indent}V {{");
        assigns(out, &format!("{indent}    "), &v.assigns);
        let _ = writeln!(out, "{indent}}}");
    }
}

/// A block of `MacroDefs` or `Procedures`: 1450-1999. `W` names the waveform table, `C` is the
/// condition, `V` a vector and `Shift` the vector that repeats for each scan cell.
fn blocks(out: &mut String, section: &str, table: &str, list: &[Block]) {
    if list.is_empty() {
        return;
    }
    let mut list: Vec<&Block> = list.iter().collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    let _ = writeln!(out, "{section} {{");
    for b in list {
        let _ = writeln!(out, "    {} {{", q(&b.name));
        let _ = writeln!(out, "        W {};", q(table));
        if !b.condition.is_empty() {
            out.push_str("        C {\n");
            assigns(out, "            ", &b.condition);
            out.push_str("        }\n");
        }
        for v in &b.vectors {
            vector(out, "        ", v);
        }
        out.push_str("    }\n");
    }
    out.push_str("}\n\n");
}

/// The STIL text of `p`.
#[must_use]
pub fn write(p: &Protocol) -> String {
    let mut out = String::new();
    // The version statement is 1450-1999; the `Design 2005` block is 1450.1.
    out.push_str("STIL 1.0 { Design 2005; }\n\n");
    // `Header`: 1450-1999. No date, so the text is the same on every run.
    let _ = writeln!(out, "Header {{\n    Title {};\n}}\n", q(&p.title));
    signals(&mut out, p);
    signal_groups(&mut out, p);
    timing(&mut out, p);
    let mut chains: Vec<&ScanChain> = p.chains.iter().collect();
    chains.sort_by(|a, b| a.name.cmp(&b.name));
    scan_structures(&mut out, &chains);
    blocks(&mut out, "Procedures", &p.timing.table, &p.procedures);
    blocks(&mut out, "MacroDefs", &p.timing.table, &p.macros);
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}
