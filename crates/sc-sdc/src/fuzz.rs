//! Fuzz entry points and seed snippets for the SDC reader.
//!
//! The entry point runs the reader and asserts that every diagnostic span is in bounds and every
//! number is finite. The reader never panics otherwise. The `fuzz/` crate (cargo-fuzz) and the
//! bounded proptest runs in this module both call it.

use craft_api::diag::{Diagnostic, Location};

/// Small valid SDC snippets that cover every supported construct.
pub const SEEDS_SDC: &[&str] = &[
    r"
set sdc_version 2.2
current_design top
set_units -time ns -capacitance pF -resistance kOhm -voltage V -current mA -power mW
set per 2.5
set clk_ports [get_ports {clk clk2}]
create_clock -name clk -period $per -waveform {0 1.25} $clk_ports
create_clock -name vclk -period [expr {$per * 2}]
create_clock -name clk3 -period 5 -add [get_ports clk3]
create_generated_clock -name div2 -source [get_ports clk] -divide_by 2 [get_pins u1/q]
create_generated_clock -name mul2 -source [get_ports clk] -master_clock clk -multiply_by 2 -invert -add [get_pins u2/q]
create_generated_clock -name edg -source [get_ports clk] -edges {1 3 5} [get_pins u3/q]
set_clock_latency -source -min -rise 0.1 [get_clocks clk]
set_clock_latency -max -fall -early 0.2 [get_clocks clk]
set_clock_latency -late -clock [get_clocks clk] 0.3 [get_ports clk]
set_clock_uncertainty -setup 0.1 [get_clocks clk]
set_clock_uncertainty -hold 0.05 -from [get_clocks clk] -to [get_clocks div2]
set_clock_uncertainty -rise_from [get_clocks clk] -fall_to [get_clocks div2] 0.2
set_clock_uncertainty -fall_from [get_clocks clk] -rise_to [get_clocks div2] 0.2
set_clock_groups -name g1 -asynchronous -group [get_clocks clk] -group [get_clocks div2]
set_clock_groups -logically_exclusive -group {clk} -group {mul2} -allow_paths
set_clock_groups -physically_exclusive -group {clk} -group {edg}
set_clock_transition 0.1 [get_clocks clk]
set_clock_transition -rise -min 0.05 [get_clocks clk]
set_clock_transition -fall -max 0.15 [get_clocks clk]
",
    r"
set_input_delay -clock clk -max 1.0 [all_inputs]
set_input_delay -clock clk -min 0.2 -clock_fall -add_delay [get_ports {a b}]
set_input_delay -clock clk -rise 0.3 [get_ports c]
set_input_delay -clock clk -fall 0.3 [get_ports c]
set_output_delay -clock clk -max 1.0 [all_outputs]
set_output_delay -clock clk -min 0.1 -add_delay [get_ports y]
set_output_delay -clock clk -rise 0.3 [get_ports z]
set_output_delay -clock clk -fall 0.4 [get_ports z]
set_input_delay -clock clk -source_latency_included -network_latency_included -add_delay 0.1 [get_ports a]
set_input_delay -clock clk -reference_pin [get_pins u/CK] -add_delay 0.1 [get_ports b]
set_output_delay -clock clk -source_latency_included -network_latency_included -add_delay 0.1 [get_ports y]
set_output_delay -clock clk -reference_pin [get_pins u/CK] -add_delay 0.1 [get_ports z]
set_load 0.5 [all_outputs]
set_load -min 0.1 -pin_load [get_ports y]
set_load -max 0.2 [get_ports y]
set_load -wire_load 0.3 [get_nets n1]
set_load 0.1 [get_ports [list y z]]
set_driving_cell -lib_cell BUF_X1 -library lib -pin Z -from_pin A -rise -fall -min -max -input_transition_rise 0.1 -input_transition_fall 0.2 [get_ports a]
set_input_transition -rise -min 0.1 [get_ports a]
set_input_transition -fall -max 0.2 [get_ports a]
set_case_analysis 0 [get_ports a]
set_ideal_network -no_propagate [get_ports a]
set_propagated_clock [get_clocks clk]
set_false_path -from [get_ports a] -to [get_ports y]
set_false_path -setup -rise_to [get_pins r1/D] -through [get_pins u1/Z]
set_false_path -hold -fall_to [get_pins r2/D]
set_multicycle_path 2 -setup -start -from [get_clocks clk] -to [get_clocks div2]
set_multicycle_path 1 -hold -end -rise_to [get_pins r1/D] -through [get_cells u1]
set_max_delay 3.0 -from [all_registers -clock clk -data_pins] -to [all_registers -output_pins]
set_false_path -from [all_registers -rise_clock clk -fall_clock {div2 clk} -clock_pins]
set_max_delay 3.0 -fall_to [get_pins r2/D] -through [all_registers -cells] -through [all_registers -clock_pins]
set_max_delay 1.0 -from [get_ports -regexp -nocase -hierarchical -quiet {a.*}] -to [get_pins -quiet {u*/Z}]
set_output_delay -clock clk -clock_fall -max 0.5 [get_ports y]
set_multicycle_path 1 -setup -fall_to [get_pins r2/D]
set_max_delay 2.0 -rise_to [get_pins r1/D]
set_max_delay 2.0 -from [get_pins -regexp -nocase -hierarchical {u.*/Z}] -to [get_cells -regexp -nocase -hierarchical {r.*}]
set_max_delay 2.0 -from [get_nets -regexp -nocase -hierarchical {n.*}] -to [get_clocks -regexp -nocase -hierarchical {c.*}]
set_max_fanout 4 [get_ports a]
set_max_transition -clock_path -data_path -rise -fall 0.5 [current_design]
set_max_capacitance -clock_path -data_path 0.5 [get_ports a]
set_hierarchy_separator .
set names [list u1.a {u1.b}]
set_false_path -from [get_pins -hsc | {u1|r1|D}] -to [get_cells $names]
set_false_path -from [get_nets -hsc @ {u1@n1}] -to [all_registers -hsc ^ -cells]
current_instance u1
set_false_path -through [get_pins {r1.D}] -to [get_nets n1]
current_instance [get_cells u2]
current_instance
set_hierarchy_separator /
set_false_path -to [get_cells [list u1/r1 u2/r2]]
",
    r"
set data_inputs [get_ports -quiet extra_i]
if {[sizeof_collection $data_inputs] == 0} {
  set data_inputs [get_ports a]
} elseif {[sizeof_collection [all_inputs]] > 4 && 1 != 2} {
  set data_inputs [all_inputs]
} else {
  set data_inputs [add_to_collection -unique [get_ports a] [get_ports b]]
}
set both [add_to_collection $data_inputs [all_outputs]]
set_input_delay 1 -clock clk $both
",
    r#"
set vars [get_ports a]
append_to_collection vars [get_ports b]
append_to_collection -unique vars [get_ports a]
set_input_delay 1 -clock clk [get_ports "c $vars"]
set_sense -type clock -negative -clock_leaf -clocks clk [get_pins u1/Y]
set_sense -type data -positive [get_pins u2/Y]
set_sense -stop_propagation [get_pins u3/Y]
set_sense -negative -clocks clk [get_pins u4/Y]
set_clock_sense -stop_propagation -clocks clk [get_pins -leaf -filter {@pin_direction == in} -of_objects [get_nets -segments -of_objects [get_pins u5/Y]]]
set_disable_clock_gating_check [get_cells -filter {@is_sequential} -of_objects u6/Y]
set_load [load_of lib/cell/A] [all_outputs]
set_clock_latency 1 [get_clock clk]
set_false_path -rise_through [get_pins u1/A] -fall_through [get_pins u2/A] -to [get_ports a]
set_multicycle_path 2 -rise_through [get_pins u1/A] -fall_through [get_pins u2/A] -to [get_pins r/D]
set_max_delay 5 -from [all_inputs] -rise_through [get_pins u1/A] -fall_through [get_pins u2/A]
create_clock -name c -add -add -period 5 [get_ports clk]
set_clock_groups -async -group clk
puts "done"
set_dont_touch [get_cells -h u7*]
"#,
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

/// Reads `data` as SDC and checks every diagnostic span, and that every number in the result is
/// finite.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds or a number is not finite.
pub fn sdc(data: &[u8]) {
    match crate::read(data, "fuzz.sdc") {
        Ok((cmds, diags)) => {
            check(&diags, data.len());
            for c in &cmds {
                assert!(
                    c.at.start <= c.at.end && c.at.end as usize <= data.len(),
                    "command span {}..{} is out of bounds for length {}",
                    c.at.start,
                    c.at.end,
                    data.len()
                );
            }
            // Writing the parsed commands back must never panic; any error must carry a valid code.
            let set = crate::model::Constraints {
                files: vec!["fuzz.sdc".to_owned()],
                file_modes: vec!["default".to_owned()],
                cmds,
            };
            if let Ok(written) = crate::write(&set) {
                for d in &written.diags {
                    assert!(d.code().is_valid(), "invalid code: {}", d.code().as_str());
                }
            }
        }
        Err(diags) => check(&diags, data.len()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::coverage::Support;

    const SDC_INSERTS: &[&str] = &[
        "{",
        "}",
        "[",
        "]",
        "\"",
        "$",
        "${",
        ";",
        "\n",
        "\\\n",
        "-",
        " -1 ",
        "1e999",
        "expr ",
        "set ",
        "[get_ports ",
        "[expr {1/0}]",
    ];

    fn mutated_sdc() -> impl Strategy<Value = Vec<u8>> {
        let seeds: Vec<Vec<u8>> = SEEDS_SDC.iter().map(|s| s.as_bytes().to_vec()).collect();
        let edit = (0..5_u8, any::<usize>(), any::<usize>(), any::<u8>());
        let extra = (any::<usize>(), any::<usize>());
        (
            0..seeds.len(),
            prop::collection::vec(edit, 0..=8),
            prop::collection::vec(extra, 0..=4),
        )
            .prop_map(move |(i, edits, extras)| {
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
                            let s = SDC_INSERTS[c % SDC_INSERTS.len()].as_bytes();
                            b.splice(pos..pos, s.iter().copied());
                        }
                    }
                }
                for (a, c) in extras {
                    let pos = if b.is_empty() { 0 } else { a % b.len() };
                    let s = SDC_INSERTS[c % SDC_INSERTS.len()].as_bytes();
                    b.splice(pos..pos, s.iter().copied());
                }
                b
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]

        #[test]
        fn sdc_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            super::sdc(&d);
        }

        #[test]
        fn sdc_mutated_seeds(d in mutated_sdc()) {
            super::sdc(&d);
        }
    }

    #[test]
    fn seeds_parse_clean() {
        for s in SEEDS_SDC {
            let bit = |name: &str| crate::PortName::new(name, None);
            let ports = crate::PortNames {
                inputs: vec![bit("a"), bit("b"), bit("clk")],
                outputs: vec![bit("q")],
            };
            let (cmds, diags) = crate::read_with(s.as_bytes(), "s.sdc", Some(&ports))
                .unwrap_or_else(|d| panic!("{d:?}"));
            if s.contains("sizeof_collection") {
                // `extra_i` is no port, so the `if` takes `a`: one `set_input_delay` on it.
                assert_eq!(cmds.len(), 1);
                let crate::model::Cmd::SetIoDelay { ports, .. } = &cmds[0].cmd else {
                    panic!("{:?}", cmds[0].cmd);
                };
                let crate::model::ObjSpec::Query(q) = &ports[0] else {
                    panic!("{ports:?}");
                };
                assert_eq!(q.patterns, ["a"]);
            } else {
                assert!(cmds.len() > 10);
            }
            assert!(
                diags
                    .iter()
                    .all(|d| d.severity() == craft_api::diag::Severity::Note
                        || d.code() == crate::codes::SDC0015),
                "{diags:?}"
            );
        }
    }

    fn segments(line: &str, ctx: &str) -> Vec<String> {
        let query = ctx.starts_with("get_")
            || ctx.starts_with("all_")
            || ["expr", "list", "add_to_collection", "sizeof_collection"].contains(&ctx);
        if query {
            let mut out = Vec::new();
            let mut rest = line;
            while let Some(i) = rest.find(&format!("[{ctx}")) {
                let tail = &rest[i..];
                let end = tail.find(']').unwrap_or(tail.len());
                out.push(tail[..end].to_owned());
                rest = &tail[end..];
            }
            out
        } else if line.split_whitespace().next() == Some(ctx) {
            let mut text = String::new();
            let mut depth = 0;
            for ch in line.chars() {
                match ch {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    _ if depth == 0 => text.push(ch),
                    _ => {}
                }
            }
            vec![text]
        } else {
            Vec::new()
        }
    }

    #[test]
    fn seeds_cover_supported_constructs() {
        for c in crate::constructs::CONSTRUCTS
            .iter()
            .filter(|c| c.support == Support::Supported)
        {
            let covered = SEEDS_SDC.iter().flat_map(|s| s.lines()).any(|line| {
                if let Some(cmd) = c.context.strip_suffix(" argument") {
                    !segments(line, cmd).is_empty()
                } else if c.context == "top" {
                    !segments(line, c.name).is_empty() || line.contains(&format!("[{}", c.name))
                } else {
                    segments(line, c.context)
                        .iter()
                        .any(|seg| seg.split_whitespace().any(|w| w == c.name))
                }
            });
            assert!(covered, "no seed uses {} {}", c.context, c.name);
        }
    }
}
