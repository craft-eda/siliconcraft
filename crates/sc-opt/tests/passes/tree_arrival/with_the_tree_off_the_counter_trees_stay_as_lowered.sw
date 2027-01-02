# RUN: word(lower),bit(tree_arrival)
# SDC: late_h.sdc
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = input "d" : i8
  %4 = input "e" : i8
  %5 = input "f" : i8
  %6 = input "g" : i8
  %7 = input "h" : i8
  %8 = macc add %0, add %1, add %2, add %3, add %4, add %5, add %6, add %7 : i8
  output "y" %8
}
# CHECK: // tree: 0 regions, 0 sites, 0 rebuilt, 0 kept_no_gain, 0 checked, 0 open, 0 full adders, 0 half adders, skipped: none
# CHECK: // record top.sum0 Sum parent - addends 8 gates 218
# CHECK-NEXT: // record top.add0 Add parent top.sum0 addends 0 gates 40
# CHECK: // depth from input h: 16
