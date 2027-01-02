//! The trial of the stage `datapath` timed as units (the top with its blocks cut and each block
//! as a design of its own) against the trial timed with copies of the shared block.
#![allow(clippy::unwrap_used, reason = "tests")]

use sc_synth::host::WordText;

use crate::case_checks::lib_set;
use crate::datapath_host::{Datapathed, run_datapath};

const BLOCK: &str = r#"sc.word 1
module "blk" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = add %0, %1 : i8
  output "y" %2
}
"#;

/// A top that uses `blk` twice, with the inputs of each instance of its own.
const TWICE: &str = r#"module "top" {
  %0 = input "a0" : i8
  %1 = input "b0" : i8
  %2 = input "a1" : i8
  %3 = input "b1" : i8
  %4 = inst "blk" "u0" (%0, %1) : i8
  %5 = inst "blk" "u1" (%2, %3) : i8
  output "y0" %4
  output "y1" %5
}
"#;

/// A top that uses `blk` once.
const ONCE: &str = r#"module "top" {
  %0 = input "a0" : i8
  %1 = input "b0" : i8
  %4 = inst "blk" "u0" (%0, %1) : i8
  output "y0" %4
}
"#;

/// Both instances see the same times.
const SAME: &str = "set_units -time ps -capacitance fF\n\
create_clock -name clk -period 400\n\
set_input_delay 100 -clock clk [get_ports {a0* b0* a1* b1*}]\n\
set_output_delay 50 -clock clk [get_ports {y0* y1*}]\n\
set_load 2 [get_ports {y0* y1*}]\n";

/// The same times for the top of one instance.
const SAME_ONCE: &str = "set_units -time ps -capacitance fF\n\
create_clock -name clk -period 400\n\
set_input_delay 100 -clock clk [get_ports {a0* b0*}]\n\
set_output_delay 50 -clock clk [get_ports {y0*}]\n\
set_load 2 [get_ports {y0*}]\n";

/// The inputs of the first instance are late.
const LATE: &str = "set_units -time ps -capacitance fF\n\
create_clock -name clk -period 400\n\
set_input_delay 0 -clock clk [get_ports {a1* b1*}]\n\
set_input_delay 900 -clock clk [get_ports {a0[0] a0[1] a0[2] a0[3] b0[0] b0[1] b0[2] b0[3]}]\n\
set_output_delay 0 -clock clk [get_ports {y0* y1*}]\n\
set_load 2 [get_ports {y0* y1*}]\n";

fn run(top: &str, sdc: &str, line: &str, threads: usize) -> Datapathed {
    let text = WordText::read(&format!("{BLOCK}{top}"), "t.sw").unwrap();
    craft_kernel::run_at(threads, || {
        run_datapath(&text, line, Some((sdc, "t.sdc")), lib_set())
    })
    .unwrap()
    .unwrap_or_else(|d| panic!("{}: {}", d.code().as_str(), d.message))
}

const COPIES: &str = "word(lower),bit(datapath)";
const UNITS: &str = "word(lower),bit(datapath) block=blk";

fn notes(d: &Datapathed, code: &str) -> usize {
    d.lines.iter().filter(|l| l.starts_with(code)).count()
}

/// The times the unit path reads equal, bit for bit, those of the copies path when both
/// instances have the same context: the arrival at the operands, the required time at the
/// results and the slack of every candidate. The paths are the same through the block from its
/// inputs to its outputs, so the slack at the results counts the required time of the top.
#[test]
fn identical_instance_contexts_give_the_times_of_the_copies() {
    let copies = run(TWICE, SAME, COPIES, 1);
    let units = run(TWICE, SAME, UNITS, 1);
    assert_eq!(notes(&copies, "OPT0235"), 1, "{:?}", copies.lines);
    assert_eq!(
        notes(&units, "OPT0235") + notes(&units, "OPT0236") + notes(&units, "OPT0237"),
        0
    );
    assert_eq!(units.out.report.len(), 1);
    assert_eq!(units.out.report, copies.out.report);
    let bits = |d: &Datapathed| {
        d.out
            .report
            .iter()
            .flat_map(|r| {
                let p = |p: &Option<sc_opt::datapath::Profile>| {
                    p.as_ref().map(|p| [p.min.to_bits(), p.max.to_bits()])
                };
                [p(&r.operand_arrival), p(&r.result_required)]
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(bits(&units), bits(&copies));
}

/// A site on a path from a block input to a block output reads the slack of the flat design:
/// the required time at the output of the block comes from the top, whatever instance is late.
#[test]
fn a_site_on_a_path_through_the_block_reads_the_slack_of_the_copies() {
    let copies = run(TWICE, LATE, COPIES, 1);
    let units = run(TWICE, LATE, UNITS, 1);
    assert_eq!(notes(&units, "OPT0236"), 0, "{:?}", units.lines);
    assert_eq!(units.out.report.len(), copies.out.report.len());
    assert_eq!(units.out.report.len(), 1);
    for (u, c) in units.out.report.iter().zip(&copies.out.report) {
        let slack = |r: &sc_opt::datapath::RegionReport| {
            r.candidates
                .iter()
                .map(|k| k.slack_ps.map(f64::to_bits))
                .collect::<Vec<_>>()
        };
        assert_eq!(slack(u), slack(c), "{}", u.region);
        assert_eq!(u.chosen, c.chosen);
    }
}

/// A block that one instance uses is no shared module: the trial is timed as it is without
/// units, with no note of either.
#[test]
fn a_block_used_once_takes_the_old_path() {
    let once = run(ONCE, SAME_ONCE, UNITS, 1);
    let plain = run(ONCE, SAME_ONCE, COPIES, 1);
    assert_eq!(
        notes(&once, "OPT0235") + notes(&once, "OPT0236") + notes(&once, "OPT0237"),
        0
    );
    assert_eq!(once.print(), plain.print());
    assert_eq!(once.out.report, plain.out.report);
}

/// The units give the same result at one and at eight threads.
#[test]
fn the_units_give_the_same_result_at_one_and_eight_threads() {
    let one = run(TWICE, LATE, UNITS, 1);
    let eight = run(TWICE, LATE, UNITS, 8);
    assert_eq!(one.print(), eight.print());
    assert_eq!(one.out.report, eight.out.report);
}

const CHAIN_BLOCK: &str = r#"sc.word 1
module "blk" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = add %0, %1 : i8
  %4 = add %3, %2 : i8
  output "y" %4
}
"#;

const CHAIN_TWICE: &str = r#"module "top" {
  %0 = input "a0" : i8
  %1 = input "b0" : i8
  %2 = input "c0" : i8
  %3 = input "a1" : i8
  %4 = input "b1" : i8
  %5 = input "c1" : i8
  %6 = inst "blk" "u0" (%0, %1, %2) : i8
  %7 = inst "blk" "u1" (%3, %4, %5) : i8
  output "y0" %6
  output "y1" %7
}
"#;

const CHAIN_SDC: &str = "set_units -time ps -capacitance fF\n\
create_clock -name clk -period 400\n\
set_input_delay 100 -clock clk [get_ports {a0* b0* c0* a1* b1* c1*}]\n\
set_output_delay 0 -clock clk [get_ports {y0* y1*}]\n\
set_load 2 [get_ports {y0* y1*}]\n";

/// The critical logic of a block runs from port to port: the remap of the block, which sees the
/// required time of the top across it, covers it as the remap of the copies does, so the second
/// adder of the chain reads the operand arrivals that the first one gives after the remap, and
/// the report of the units equals that of the copies.
#[test]
fn a_block_whose_critical_logic_runs_port_to_port_is_remapped_as_the_copies_are() {
    let run = |top: &str, line: &str| {
        let text = WordText::read(&format!("{CHAIN_BLOCK}{top}"), "t.sw").unwrap();
        run_datapath(&text, line, Some((CHAIN_SDC, "t.sdc")), lib_set())
            .unwrap_or_else(|d| panic!("{}: {}", d.code().as_str(), d.message))
    };
    let copies = run(CHAIN_TWICE, COPIES);
    let units = run(CHAIN_TWICE, UNITS);
    assert_eq!(notes(&units, "OPT0236"), 0, "{:?}", units.lines);
    assert_eq!(copies.out.report.len(), 2);
    assert_eq!(units.out.report, copies.out.report);
}
