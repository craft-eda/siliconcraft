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
