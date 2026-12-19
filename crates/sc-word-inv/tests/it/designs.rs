//! The designs of the tests, as Word IR text.

/// A counter that counts up to 10 and holds there (`en` counts, `rst` clears), with the property
/// `ok`: the count is at most 10.
pub(crate) const COUNTER: &str = r#"sc.word 1
module "counter" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "en" : i1
  %3 = const 0x0 : i4
  %4 = const 0x1 : i4
  %5 = const 0xa : i4
  %6 = add %9, %4 : i4
  %7 = icmp ult %9, %5 : i1
  %8 = mux %7, %6, %9 : i4
  %9 = reg "q[3:0]" %0, %8 en %2 rst sync %1, %3 : i4
  %10 = icmp ule %9, %5 : i1
  output "ok" %10
}
"#;

/// The same counter without the saturation: the count reaches 15, so the property `ok` (at most
/// 14) is violated.
pub(crate) const COUNTER_BAD: &str = r#"sc.word 1
module "counter" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "en" : i1
  %3 = const 0x0 : i4
  %4 = const 0x1 : i4
  %5 = const 0xe : i4
  %6 = add %7, %4 : i4
  %7 = reg "q[3:0]" %0, %6 en %2 rst sync %1, %3 : i4
  %8 = icmp ule %7, %5 : i1
  output "ok" %8
}
"#;

/// A FIFO of two entries as two valid bits (`v0` the head), with pushes and pops. The property
/// `ok`: the valid bits are contiguous from entry 0 (`v1` implies `v0`).
pub(crate) const FIFO: &str = r#"sc.word 1
module "fifo2" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "push" : i1
  %3 = input "pop" : i1
  %4 = const 0x0 : i1
  %5 = const 0x1 : i1
  %6 = not %13 : i1
  %7 = and %2, %6 : i1
  %8 = and %3, %12 : i1
  %9 = and %7, %12 : i1
  %10 = or %12, %7 : i1
  %11 = or %13, %9 : i1
  %12 = reg "v0" %0, %14 rst sync %1, %4 : i1
  %13 = reg "v1" %0, %15 rst sync %1, %4 : i1
  %14 = mux %8, %16, %10 : i1
  %15 = mux %8, %4, %11 : i1
  %16 = or %13, %7 : i1
  %17 = not %13 : i1
  %18 = or %17, %12 : i1
  output "ok" %18
}
"#;

/// A chain `a -> b -> c` that holds `a` at 0: the property `ok` (`c` is 0) needs the three
/// registers to be 0, so an invariant of the property alone is not inductive.
pub(crate) const CHAIN: &str = r#"sc.word 1
module "chain" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = const 0x0 : i1
  %3 = reg "a" %0, %3 rst sync %1, %2 : i1
  %4 = reg "b" %0, %3 rst sync %1, %2 : i1
  %5 = reg "c" %0, %4 rst sync %1, %2 : i1
  %6 = not %5 : i1
  output "ok" %6
}
"#;

/// The counter below a wrapper, to check the names of a state in an instance.
pub(crate) const WRAPPED: &str = r#"sc.word 1
module "counter" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "en" : i1
  %3 = const 0x0 : i4
  %4 = const 0x1 : i4
  %5 = const 0xa : i4
  %6 = add %9, %4 : i4
  %7 = icmp ult %9, %5 : i1
  %8 = mux %7, %6, %9 : i4
  %9 = reg "q[3:0]" %0, %8 en %2 rst sync %1, %3 : i4
  %10 = icmp ule %9, %5 : i1
  output "ok" %10
}
module "wrap" {
  %0 = input "clk_i" : i1
  %1 = input "rst_ni" : i1
  %2 = input "en" : i1
  %3 = not %1 : i1
  %4 = inst "counter" "u" (%0, %3, %2) : i1
  output "ok_o" %4
}
"#;

/// Two registers: `r` takes the input `d` every step and `q` takes the input `e`. Both reset
/// to 0.
pub(crate) const TWO_REGS: &str = r#"sc.word 1
module "tworegs" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "d" : i4
  %3 = input "e" : i4
  %4 = const 0x0 : i4
  %5 = reg "r[3:0]" %0, %2 rst sync %1, %4 : i4
  %6 = reg "q[3:0]" %0, %3 rst sync %1, %4 : i4
  output "r_o" %5
}
"#;

/// A monitor that reads `reg` (a binding name) and has the property `ok`: it is not 5.
pub(crate) fn mon_not5(reg: &str) -> String {
    format!(
        r#"sc.word 1
module "mon" {{
  %0 = input "{reg}" : i4
  %1 = const 0x5 : i4
  %2 = icmp ne %0, %1 : i1
  output "ok" %2
}}
"#
    )
}

/// As [`mon_not5`] with the assumption that the input `d` is not 5 in every step.
pub(crate) const MON_NOT5_ASSUME_D: &str = r#"sc.word 1
module "mon" {
  %0 = input "reg:r[3:0]" : i4
  %1 = input "in:d" : i4
  %2 = const 0x5 : i4
  %3 = icmp ne %0, %2 : i1
  %4 = icmp ne %1, %2 : i1
  output "ok" %3
  output "assume_d" %4
}
"#;

/// A monitor over the registers of the two-entry FIFO: `v1` implies `v0`.
pub(crate) const MON_FIFO: &str = r#"sc.word 1
module "mon" {
  %0 = input "reg:v0" : i1
  %1 = input "reg:v1" : i1
  %2 = not %1 : i1
  %3 = or %2, %0 : i1
  output "ok" %3
}
"#;

/// A monitor with a register `D` that has no reset and keeps its value (free at the start), the
/// assumption that the input `d` is `D` in every step and the property that `r` is 0 or `D`.
pub(crate) const MON_STICKY: &str = r#"sc.word 1
module "mon" {
  %0 = input "clk" : i1
  %1 = input "reg:r[3:0]" : i4
  %2 = input "in:d" : i4
  %3 = reg "D[3:0]" %0, %3 : i4
  %4 = icmp eq %2, %3 : i1
  %5 = const 0x0 : i4
  %6 = icmp eq %1, %5 : i1
  %7 = icmp eq %1, %3 : i1
  %8 = or %6, %7 : i1
  output "assume_d_is_D" %4
  output "r_is_0_or_D" %8
}
"#;

/// A second monitor that reads the register `D` of `mon` and has the property that `r` is 0 or
/// `D`.
pub(crate) const MON_READS_D: &str = r#"sc.word 1
module "mon2" {
  %0 = input "reg:r[3:0]" : i4
  %1 = input "mon:mon.D[3:0]" : i4
  %2 = const 0x0 : i4
  %3 = icmp eq %0, %2 : i1
  %4 = icmp eq %0, %1 : i1
  %5 = or %3, %4 : i1
  output "r_is_0_or_D" %5
}
"#;

/// A monitor with a sticky flag `ok` that the reset of the design sets and that a step clears when
/// the input `d` is 5; the property: `ok` implies that `r` is not 5.
pub(crate) const MON_OK_FLAG: &str = r#"sc.word 1
module "mon" {
  %0 = input "clk" : i1
  %1 = input "in:rst" : i1
  %2 = input "reg:r[3:0]" : i4
  %3 = input "in:d" : i4
  %4 = const 0x5 : i4
  %5 = const 0x1 : i1
  %6 = icmp ne %3, %4 : i1
  %7 = and %8, %6 : i1
  %8 = reg "ok" %0, %7 rst sync %1, %5 : i1
  %9 = icmp ne %2, %4 : i1
  %10 = not %8 : i1
  %11 = or %10, %9 : i1
  output "ok_implies_r_not_5" %11
}
"#;
