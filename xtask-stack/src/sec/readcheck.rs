//! The check of the RTL as the reader hands it over.
//!
//! `read_slang` (Yosys 0.70) drops the process of a register that has an asynchronous reset and
//! a clocked branch that is constant false (`if (!rst_n) r <= 5; else if (!4'd6) r <= d;`) and
//! drives the variable, or the written bits of it, with constant x instead (`cell $buf` with an
//! `A` that has x bits, or a module level `connect`). The gold side is then weaker than the RTL:
//! gold x matches any value of the netlist, so a netlist that resets the register to another
//! value would be proved. The RTLIL of the same variable looks the same when nothing drives it
//! at all, so the two cannot be told apart after the read.
//!
//! The check reads the RTLIL written right after the read (`hierarchy -check`, before `proc`)
//! and lists every public wire that
//!
//! - is not a port of the top module (a port that is x in every state is reported as vacuous by
//!   the definedness check, which sees it as an output),
//! - has any bit in the driven side of a `$buf` whose input, or of a module level `connect`
//!   whose source, has an x bit (the sides are signal specifications: `\r`, `\r [3]`,
//!   `\r [3:2]`, `\g[0].r`, concatenations), and
//! - is read by a cell or a connection.
//!
//! Reads are per whole wire: a register of which only some bits were dropped is refused when any
//! of its bits is read, also when nothing reads the dropped bits (conservative).
//!
//! The command refuses such an RTL. A variable that nothing reads is harmless and passes (the
//! unused `i_dst.rptr_bin_d` of the FIFO of the pinned designs). The cost is that RTL which
//! reads a variable that nothing drives, or that assigns x to part of a variable it reads, is
//! refused too.

use std::collections::BTreeSet;

/// The text that every refusal of this check contains, so that a caller can tell it from other
/// refusals.
pub const MARK: &str = "driven by x";

/// One item of a signal specification: a wire (whole or sliced) or a constant.
#[derive(Debug, PartialEq, Eq)]
enum Item<'a> {
    Wire(&'a str),
    Const(&'a str),
}

/// The items of a signal specification such as `{ \a [3:2] 2'x1 \b }`. A slice token (`[..]`)
/// belongs to the wire before it. A name has no blanks in RTLIL, so a token is a name.
fn sigspec(value: &str) -> Vec<Item<'_>> {
    value
        .split_whitespace()
        .filter(|t| !matches!(*t, "{" | "}") && !t.starts_with('['))
        .map(|t| {
            // A name starts with `\` or `$` and may hold any other character, an apostrophe
            // too; every other token is a constant.
            if t.starts_with(['\\', '$']) {
                Item::Wire(t)
            } else {
                Item::Const(t)
            }
        })
        .collect()
}

/// Whether a constant such as `4'x01x` has an x bit.
fn has_x(c: &str) -> bool {
    c.split_once('\'')
        .is_some_and(|(_, bits)| bits.contains('x'))
}

/// Everything read from one module.
#[derive(Default)]
struct Module {
    top: bool,
    wires: BTreeSet<String>,
    x_driven: BTreeSet<String>,
    reads: BTreeSet<String>,
}

impl Module {
    fn found(&self, out: &mut BTreeSet<String>) {
        for w in &self.x_driven {
            if self.wires.contains(w) && self.reads.contains(w) {
                out.insert(w.trim_start_matches('\\').to_owned());
            }
        }
    }

    fn read(&mut self, value: &str) {
        for i in sigspec(value) {
            if let Item::Wire(w) = i {
                self.reads.insert(w.to_owned());
            }
        }
    }

    fn drive_x(&mut self, value: &str) {
        for i in sigspec(value) {
            if let Item::Wire(w) = i {
                self.x_driven.insert(w.to_owned());
            }
        }
    }
}

/// The public wires of the modules of `text` that are driven by x bits and read. Ports of the
/// module `top` are left out.
#[must_use]
pub fn x_driven_reads(text: &str, top: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    let mut m = Module::default();
    let mut cell: Option<(String, Vec<(String, String)>)> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("module ") {
            m.found(&mut found);
            m = Module {
                top: rest.trim().trim_start_matches('\\') == top,
                ..Module::default()
            };
        } else if let Some(rest) = t.strip_prefix("wire ") {
            let words: Vec<&str> = rest.split_whitespace().collect();
            let is_port = m.top
                && words
                    .iter()
                    .any(|w| matches!(*w, "input" | "output" | "inout"));
            if let Some(name) = words.last()
                && name.starts_with('\\')
                && !is_port
            {
                m.wires.insert((*name).to_owned());
            }
        } else if let Some(rest) = t.strip_prefix("cell ") {
            let ty = rest.split_whitespace().next().unwrap_or("").to_owned();
            cell = Some((ty, Vec::new()));
        } else if t == "end" {
            if let Some((ty, conns)) = cell.take() {
                let port = |n: &str| conns.iter().find(|(p, _)| p == n).map(|(_, v)| v.as_str());
                let defining = ty == "$buf"
                    && port("A").is_some_and(|a| {
                        sigspec(a)
                            .iter()
                            .any(|i| matches!(i, Item::Const(c) if has_x(c)))
                    });
                if defining && let Some(y) = port("Y") {
                    m.drive_x(y);
                }
                for (p, v) in &conns {
                    if !(defining && p == "Y") {
                        m.read(v);
                    }
                }
            }
        } else if let Some(rest) = t.strip_prefix("connect ") {
            if let Some((_, conns)) = cell.as_mut() {
                if let Some((lhs, rhs)) = rest.split_once(' ') {
                    conns.push((
                        lhs.trim_start_matches('\\').to_owned(),
                        rhs.trim().to_owned(),
                    ));
                }
            } else if let Some(at) = split_sigspecs(rest) {
                // `connect <driven> <source>`: the left side is written, the right read.
                let (lhs, rhs) = rest.split_at(at);
                if sigspec(rhs)
                    .iter()
                    .any(|i| matches!(i, Item::Const(c) if has_x(c)))
                {
                    m.drive_x(lhs);
                }
                m.read(rhs);
            }
        }
    }
    m.found(&mut found);
    found.into_iter().collect()
}

/// The byte position where the second signal specification of a module level `connect` starts.
/// The first is one word with its slices (`\r [3:2]`) or a braced list.
fn split_sigspecs(rest: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut tokens = rest.split_whitespace().peekable();
    let mut end = 0;
    let mut first = true;
    while let Some(tok) = tokens.next() {
        let at = tok.as_ptr() as usize - rest.as_ptr() as usize + tok.len();
        match tok {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > 0 {
            continue;
        }
        let slice_follows = tokens.peek().is_some_and(|n| n.starts_with('['));
        if !slice_follows {
            end = at;
            first = false;
            break;
        }
    }
    (!first).then_some(end)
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

    fn module(wire: &str, defining: &str) -> String {
        format!(
            "module \\fz\n  wire input 1 \\clk\n  wire width 4 output 2 \\o\n  wire width 4 {wire}\n  {defining}\n  \
             cell $mux $5\n    connect \\A {wire}\n    connect \\B \\i\n    connect \\Y \\o\n  end\nend\n"
        )
    }

    fn buf(a: &str, y: &str) -> String {
        format!(
            "cell $buf $4\n    parameter \\WIDTH 4\n    connect \\A {a}\n    connect \\Y {y}\n  end"
        )
    }

    #[test]
    fn a_register_that_the_reader_dropped_is_found() {
        assert_eq!(
            x_driven_reads(&module("\\r", &buf("4'x", "\\r")), "fz"),
            ["r"]
        );
        assert!(refusal(&["r".to_owned()]).contains(MARK));
    }

    #[test]
    fn slices_generate_blocks_and_partial_x_are_found() {
        for (wire, y, a) in [
            ("\\g[0].r", "\\g[0].r", "4'x"),
            ("\\r", "\\r [3]", "1'x"),
            ("\\r", "\\r [3:2]", "2'x"),
            ("\\r", "{ \\r [3] \\r [0] }", "2'x"),
            ("\\r", "\\r", "4'x01x"),
            ("\\r", "\\r", "{ 2'x1 \\i [1:0] }"),
            ("\\r'q", "\\r'q", "4'x"),
            ("\\r", "\\r", "{ \\a'x 2'x }"),
        ] {
            let t = module(wire, &buf(a, y));
            let name = wire.trim_start_matches('\\');
            assert_eq!(x_driven_reads(&t, "fz"), [name], "{wire} {y} {a}");
        }
    }

    #[test]
    fn a_name_with_an_apostrophe_is_a_wire_not_a_constant() {
        assert_eq!(sigspec("\\a'x"), [Item::Wire("\\a'x")]);
        assert_eq!(sigspec("2'x1"), [Item::Const("2'x1")]);
        // A buffer from the wire `\a'x` is not an x source.
        let t = module("\\r", &buf("\\a'x", "\\r"));
        assert_eq!(x_driven_reads(&t, "fz"), Vec::<String>::new());
    }

    #[test]
    fn a_module_level_connect_of_x_is_found() {
        let t = "module \\fz\n  wire width 2 \\r\n  wire width 2 output 1 \\o\n  \
            connect \\r 2'xx\n  cell $not $1\n    connect \\A { \\r [0] \\r [1] }\n    connect \\Y \\o\n  end\nend\n";
        assert_eq!(x_driven_reads(t, "fz"), ["r"]);
        let slice = t.replace("connect \\r 2'xx", "connect \\r [1] 1'x");
        assert_eq!(x_driven_reads(&slice, "fz"), ["r"]);
        let concat = t.replace("connect \\r 2'xx", "connect { \\r [1] \\r [0] } 2'x0");
        assert_eq!(x_driven_reads(&concat, "fz"), ["r"]);
        // The source is read: a wire that only has x on the left of a join is not marked.
        let join = "module \\fz\n  wire width 2 \\a\n  wire width 2 \\b\n  wire width 2 output 1 \\o\n  \
            connect \\b \\a\n  connect \\o \\b\nend\n";
        assert_eq!(x_driven_reads(join, "fz"), Vec::<String>::new());
    }

    #[test]
    fn an_unread_variable_a_port_and_a_defined_driver_pass() {
        let t = module("\\r", &buf("4'x", "\\r"));
        let unread = t.replace("connect \\A \\r", "connect \\A \\other");
        assert_eq!(x_driven_reads(&unread, "fz"), Vec::<String>::new());
        let port = t.replace("wire width 4 \\r", "wire width 4 output 3 \\r");
        assert_eq!(x_driven_reads(&port, "fz"), Vec::<String>::new());
        // A port of a module that is not the top is not exempt.
        assert_eq!(x_driven_reads(&port, "other"), ["r"]);
        let driven = t.replace("connect \\A 4'x", "connect \\A \\i");
        assert_eq!(x_driven_reads(&driven, "fz"), Vec::<String>::new());
    }

    #[test]
    fn the_flag_resets_between_modules() {
        let t = format!(
            "{}{}",
            module("\\r", &buf("4'x", "\\r")),
            "module \\other\n  wire \\q\nend\n"
        );
        assert_eq!(x_driven_reads(&t, "fz"), ["r"]);
    }
}
