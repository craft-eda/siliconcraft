# RUN: word(lower),bit(datapath{pruned_operands=true}) prune
# SDC: loose.sdc
# MUTATE: datapath.pruned_operands_packed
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
# CHECK: // region top.add0 width 16 chosen: brent_kung -> ripple
# CHECK: // operands of top.add0: 2 positions with no role
