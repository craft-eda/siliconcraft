//! Fuzz entry points and seed snippets for the Verilog reader.
//!
//! The entry point runs the reader and asserts that every diagnostic span and every span of the
//! model is in bounds. The reader never panics otherwise. The `fuzz/` crate (cargo-fuzz) and the
//! bounded proptest runs in this module both call it.

use craft_api::diag::{Diagnostic, Location};
use craft_format::Span;

use crate::{Conns, Expr, Netlist};

/// Small valid structural Verilog snippets that cover every supported construct.
pub const SEEDS_VERILOG: &[&str] = &[
    r"
`timescale 1ns/1ps
`default_nettype none
// an ANSI module
module m1 (input [3:0] a, input b, output [3:0] y, inout io);
  parameter W = 4;
  localparam V = W * 2 - 1;
  parameter integer T = 2;
  wire [W-1:0] n;
  tri t;
  supply0 gnd;
  supply1 vdd;
  wire w = b;
  assign y = n;
  assign #1 t = vdd;
  nand_cell u1 (.A(a[0]), .B(gnd), .Y(n[0]), .Z());
  inv_cell u2 (.A({a[3:2], 2'b01}), .Y(n[2]));
  buf_cell u3 (.A({2{1'b0}}), .Y({n[3], n[1]}));
  inv_cell u4 (.A(\a[0] ), .Y(implicit_n));
endmodule
`default_nettype wire
",
    r"
/* a non-ANSI module */
(* keep *) macromodule m2 (a, b, y);
  input [3:0] a;
  input b;
  output y;
  wire signed [3:0] s;
  specify
    (a => y) = 1;
  endspecify
  inv_cell u3 (a, y);
  buf_cell u4 (b, , y), u5 (.A(b), .Y(y));
endmodule
",
];

/// Asserts that every location of every diagnostic is a span inside `0..=len`.
fn check(diags: &[Diagnostic], len: usize) {
    for d in diags {
        for loc in &d.locations {
            let Location::Span { start, end, .. } = loc else {
                panic!("diagnostic {} has a non-span location", d.code().as_str());
            };
            assert!(
                start <= end && craft_api::diag::text_index(*end) <= len,
                "diagnostic {} span {start}..{end} is out of bounds for length {len}",
                d.code().as_str()
            );
        }
    }
}

/// Reads `data` as structural Verilog and checks every diagnostic span and every span of the
/// model.
///
/// # Panics
///
/// Only when a span is out of bounds.
pub fn verilog(data: &[u8]) {
    match crate::read(data, "fuzz.v") {
        Ok((netlist, diags)) => {
            check(&diags, data.len());
            check_netlist(&netlist, data.len());
        }
        Err(diags) => check(&diags, data.len()),
    }
}

fn check_span(s: Span, len: usize) {
    assert!(
        s.start <= s.end && s.range().end <= len,
        "model span {}..{} is out of bounds for length {len}",
        s.start,
        s.end
    );
}

fn check_expr(e: &Expr, len: usize) {
    match e {
        Expr::Ref { name, .. } => check_span(name.span, len),
        Expr::Const(c) => check_span(c.span, len),
        Expr::Concat(p) | Expr::Repl(_, p) => p.iter().for_each(|e| check_expr(e, len)),
    }
}

fn check_netlist(n: &Netlist, len: usize) {
    for m in &n.modules {
        check_span(m.name.span, len);
        m.ports.iter().for_each(|p| check_span(p.span, len));
        for d in &m.decls {
            d.names.iter().for_each(|p| check_span(p.span, len));
        }
        for i in &m.insts {
            check_span(i.master.span, len);
            check_span(i.name.span, len);
            match &i.conns {
                Conns::Named(c) => {
                    for (pin, e) in c {
                        check_span(pin.span, len);
                        if let Some(e) = e {
                            check_expr(e, len);
                        }
                    }
                }
                Conns::Ordered(c) => c.iter().flatten().for_each(|e| check_expr(e, len)),
            }
        }
        for a in &m.assigns {
            check_expr(&a.lhs, len);
            check_expr(&a.rhs, len);
        }
    }
}

#[cfg(test)]
mod tests {
    use craft_format::coverage::Support;
    use proptest::prelude::*;

    use super::*;

    const INSERTS_VERILOG: &[&str] = &[
        "{",
        "}",
        "(",
        ")",
        ";",
        ":",
        "\"",
        "/*",
        "\\\n",
        "\n",
        "module",
        "endmodule",
        "'b",
        "[",
        "]",
        ".",
        "`",
        "(*",
        "*)",
        "#",
        "=",
        ",",
        "\\",
        "wire",
        "assign",
    ];

    /// A seed index and up to 8 edits.
    fn mutated(
        seeds: &'static [&'static str],
        inserts: &'static [&'static str],
    ) -> impl Strategy<Value = Vec<u8>> {
        let seeds: Vec<Vec<u8>> = seeds.iter().map(|s| s.as_bytes().to_vec()).collect();
        let edit = (0..5_u8, any::<usize>(), any::<usize>(), any::<u8>());
        (0..seeds.len(), prop::collection::vec(edit, 0..=8)).prop_map(move |(i, edits)| {
            let mut b = seeds[i].clone();
            for (kind, a, c, byte) in edits {
                let pos = if b.is_empty() { 0 } else { a % b.len() };
                match kind {
                    0 if !b.is_empty() => b[pos] ^= byte | 1,
                    1 if !b.is_empty() => {
                        let end = (pos + c % 64).min(b.len());
                        b.drain(pos..end);
                    }
                    2 => b.truncate(pos),
                    _ => {
                        let s = inserts[c % inserts.len()].as_bytes();
                        b.splice(pos..pos, s.iter().copied());
                    }
                }
            }
            b
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]

        #[test]
        fn verilog_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            verilog(&d);
        }

        #[test]
        fn verilog_mutated_seeds(d in mutated(SEEDS_VERILOG, INSERTS_VERILOG)) {
            verilog(&d);
        }
    }

    #[test]
    fn seeds_parse_clean() {
        for s in SEEDS_VERILOG {
            let (n, _) = crate::read(s.as_bytes(), "s.v").unwrap_or_else(|d| panic!("{d:?}"));
            assert_eq!(n.modules.len(), 1);
        }
    }

    #[test]
    fn seeds_cover_supported_constructs() {
        let code = strip_comments(&SEEDS_VERILOG.join("\n"));
        for c in crate::CONSTRUCTS
            .iter()
            .filter(|c| c.support == Support::Supported)
        {
            let probe = probe(c.name);
            let text = if matches!(c.name, "line_comment" | "block_comment") {
                SEEDS_VERILOG.join("\n")
            } else {
                code.clone()
            };
            assert!(
                contains_whole(&text, probe),
                "no seed uses {} {}",
                c.context,
                c.name
            );
        }
    }

    /// `text` without `//` and `/* */` comments.
    fn strip_comments(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(i) = rest.find('/') {
            out.push_str(&rest[..i]);
            let tail = &rest[i..];
            rest = if tail.starts_with("//") {
                tail.find('\n').map_or("", |n| &tail[n..])
            } else if tail.starts_with("/*") {
                tail.find("*/").map_or("", |n| &tail[n + 2..])
            } else {
                out.push('/');
                &tail[1..]
            };
        }
        out + rest
    }

    /// True when `probe` occurs in `text` and is not part of a longer name.
    fn contains_whole(text: &str, probe: &str) -> bool {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        text.match_indices(probe).any(|(i, _)| {
            let before = text[..i].chars().next_back();
            let after = text[i + probe.len()..].chars().next();
            let starts = probe.chars().next().is_some_and(|c| word(Some(c)));
            let ends = probe.chars().next_back().is_some_and(|c| word(Some(c)));
            (!starts || !word(before)) && (!ends || !word(after))
        })
    }

    /// The text that shows a syntax row of the Verilog table in a seed. Keywords and
    /// directives are their own text.
    fn probe(name: &'static str) -> &'static str {
        match name {
            "escaped_identifier" => "\\a[0] ",
            "line_comment" => "// ",
            "block_comment" => "/* ",
            "sized_literal" => "2'b01",
            "unsized_literal" => "[W-1:0]",
            "bit_select" => "a[0]",
            "part_select" => "a[3:2]",
            "concatenation" => ".A({",
            "replication" => "{2{",
            "named_connection" => "(.A(",
            "ordered_connection" => "u3 (a, y)",
            "ansi_port_list" => "m1 (input",
            "non_ansi_port_list" => "m2 (a,",
            "implicit_net" => "implicit_n",
            "empty_named_connection" => ".Z()",
            "net_decl_assignment" => "wire w = b",
            "typed_parameter" => "parameter integer T = 2",
            other => other,
        }
    }
}
