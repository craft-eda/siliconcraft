//! The check of the RTL as the reader hands it over.
//!
//! `read_slang` (Yosys 0.70) drops the process of a register that has an asynchronous reset and
//! a clocked branch that is constant false (`if (!rst_n) r <= 5; else if (!4'd6) r <= d;`) and
//! drives the variable with a constant x instead (`cell $buf` with `A` all x, or a module level
//! `connect`). The gold side is then weaker than the RTL: gold x matches any value of the
//! netlist, so a netlist that resets the register to another value is proved. The RTLIL of the
//! same variable looks the same when nothing drives it at all, so the two cannot be told apart
//! after the read.
//!
//! The check reads the RTLIL written right after the read (`hierarchy -check`, before `proc`)
//! and lists every public wire that
//!
//! - is not a port (a port that is x in every state is reported as vacuous by the definedness
//!   check, which sees it as an output),
//! - has nothing but all-x bits as its driver, and
//! - is read by a cell or a connection.
//!
//! The command refuses such an RTL. A variable that nothing reads is harmless and passes (the
//! unused `i_dst.rptr_bin_d` of the FIFO of the pinned designs). The cost is that RTL which
//! reads a variable that nothing drives is refused too; that RTL has no defined meaning in
//! hardware either.

use std::collections::BTreeSet;

/// The text that every refusal of this check contains, so that a caller can tell it from other
/// refusals.
pub const MARK: &str = "driven only by x";

/// Whether `s` is a constant of x bits only, such as `4'x` or `3'xxx`.
fn all_x(s: &str) -> bool {
    s.split_once('\'').is_some_and(|(w, bits)| {
        !w.is_empty()
            && w.bytes().all(|b| b.is_ascii_digit())
            && !bits.is_empty()
            && bits.bytes().all(|b| b == b'x')
    })
}

/// The tokens of a connection value: the wire names and the constants, without braces and
/// slice ranges.
fn tokens(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(|c: char| c.is_whitespace() || c == '{' || c == '}')
        .filter(|t| !t.is_empty())
}

/// The public non-port wires of the modules of `text` that are driven only by x and read.
#[must_use]
pub fn x_driven_reads(text: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    // Per module: the public non-port wires, the x-driven ones, and every read.
    let mut wires: BTreeSet<String> = BTreeSet::new();
    let mut x_driven: BTreeSet<String> = BTreeSet::new();
    let mut reads: BTreeSet<String> = BTreeSet::new();
    let mut cell: Option<(String, Vec<(String, String)>)> = None;
    let mut flush = |wires: &mut BTreeSet<String>,
                     x_driven: &mut BTreeSet<String>,
                     reads: &mut BTreeSet<String>| {
        for w in x_driven.iter() {
            if wires.contains(w) && reads.contains(w) {
                found.insert(w.trim_start_matches('\\').to_owned());
            }
        }
        wires.clear();
        x_driven.clear();
        reads.clear();
    };
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("module ") {
            flush(&mut wires, &mut x_driven, &mut reads);
        } else if let Some(rest) = t.strip_prefix("wire ") {
            let words: Vec<&str> = rest.split_whitespace().collect();
            let is_port = words
                .iter()
                .any(|w| matches!(*w, "input" | "output" | "inout"));
            if let Some(name) = words.last()
                && name.starts_with('\\')
                && !is_port
            {
                wires.insert((*name).to_owned());
            }
        } else if let Some(rest) = t.strip_prefix("cell ") {
            let ty = rest.split_whitespace().next().unwrap_or("").to_owned();
            cell = Some((ty, Vec::new()));
        } else if t == "end" {
            if let Some((ty, conns)) = cell.take() {
                let a = conns
                    .iter()
                    .find(|(p, _)| p == "A")
                    .map(|(_, v)| v.as_str());
                let y = conns
                    .iter()
                    .find(|(p, _)| p == "Y")
                    .map(|(_, v)| v.as_str());
                let defining = (ty == "$buf" && a.is_some_and(all_x))
                    .then_some(y)
                    .flatten()
                    .filter(|y| !y.contains(' ') && !y.contains('['));
                if let Some(y) = defining {
                    x_driven.insert(y.to_owned());
                }
                for (p, v) in &conns {
                    if defining.is_some() && p == "Y" {
                        continue;
                    }
                    reads.extend(tokens(v).map(str::to_owned));
                }
            }
        } else if let Some(rest) = t.strip_prefix("connect ") {
            let Some((lhs, rhs)) = rest.split_once(' ') else {
                continue;
            };
            match cell.as_mut() {
                Some((_, conns)) => conns.push((
                    lhs.trim_start_matches('\\').to_owned(),
                    rhs.trim().to_owned(),
                )),
                None => {
                    if all_x(rhs.trim()) && !lhs.contains('[') && !lhs.contains('{') {
                        x_driven.insert(lhs.to_owned());
                    } else {
                        reads.extend(tokens(rhs).map(str::to_owned));
                    }
                }
            }
        }
    }
    flush(&mut wires, &mut x_driven, &mut reads);
    found.into_iter().collect()
}

/// The refusal text for `names`.
#[must_use]
pub fn refusal(names: &[String]) -> String {
    format!(
        "RTL: the variable{} {} {} {MARK} and read. `read_slang` gives that for a variable that \
         nothing drives and for a register whose process it dropped (an asynchronous reset with a \
         constant false branch), and the two look the same after the read, so the gold side may \
         be weaker than the RTL; the check does not decide",
        if names.len() == 1 { "" } else { "s" },
        names
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", "),
        if names.len() == 1 { "is" } else { "are" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const DROPPED: &str = "module \\fz\n  wire input 1 \\clk\n  wire width 4 output 2 \\o\n  wire width 4 \\r\n  \
        cell $buf $4\n    parameter \\WIDTH 4\n    connect \\A 4'x\n    connect \\Y \\r\n  end\n  \
        cell $mux $5\n    connect \\A \\r\n    connect \\B \\i\n    connect \\Y \\o\n  end\nend\n";

    #[test]
    fn a_register_that_the_reader_dropped_is_found() {
        assert_eq!(x_driven_reads(DROPPED), ["r"]);
        assert!(refusal(&["r".to_owned()]).contains(MARK));
    }

    #[test]
    fn a_module_level_connect_of_x_is_found() {
        let t = "module \\fz\n  wire width 2 \\r\n  wire width 2 output 1 \\o\n  \
            connect \\r 2'xx\n  cell $not $1\n    connect \\A { \\r [0] \\r [1] }\n    connect \\Y \\o\n  end\nend\n";
        assert_eq!(x_driven_reads(t), ["r"]);
    }

    #[test]
    fn an_unread_variable_a_port_and_a_defined_driver_pass() {
        let unread = DROPPED.replace("connect \\A \\r", "connect \\A \\other");
        assert_eq!(x_driven_reads(&unread), Vec::<String>::new());
        let port = DROPPED.replace("wire width 4 \\r", "wire width 4 output 3 \\r");
        assert_eq!(x_driven_reads(&port), Vec::<String>::new());
        let driven = DROPPED.replace("connect \\A 4'x", "connect \\A \\i");
        assert_eq!(x_driven_reads(&driven), Vec::<String>::new());
        let partly = DROPPED.replace("4'x", "4'x01x");
        assert_eq!(x_driven_reads(&partly), Vec::<String>::new());
    }

    #[test]
    fn the_flag_resets_between_modules() {
        let t = format!("{DROPPED}{}", "module \\other\n  wire \\q\nend\n");
        assert_eq!(x_driven_reads(&t), ["r"]);
    }
}
