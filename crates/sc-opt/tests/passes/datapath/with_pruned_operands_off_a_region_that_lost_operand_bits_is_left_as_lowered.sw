# RUN: word(lower),bit(datapath) prune
# SDC: loose.sdc
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = and %0, %1 : i16
  %3 = input "b2" : i14
  %4 = const 0x0 : i2
  %5 = concat %3, %4 : i16
  %6 = add %2, %5 : i16
  %7 = extract %6, 2 : i14
  output "y" %7
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // SYN1402: 1 adder regions are left as lowered: 1 operands
# CHECK: // region top.add0 width 16 skipped: - -> -
# CHECK: // skipped top.add0: operands (operand positions with no role: a has 2..15, b has 0..15 of 16)
