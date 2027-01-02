# RUN: word(lower),bit(tree_arrival{tree=true})
# SDC: late_c.sdc
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = macc add %0 mul %1, add %2 : i4
  %5 = macc add %0 mul %1, add %3 : i4
  output "y" %4
  output "y2" %5
}
# CHECK: // SYN1417: 2 sum regions keep the counter tree of the lowering: 1 read_from_outside, 1 reads_outside
# CHECK-NEXT: // tree: 2 regions, 0 sites, 0 rebuilt, 0 kept_no_gain, 0 checked, 0 open, 0 full adders, 0 half adders, skipped: 1 read_from_outside, 1 reads_outside
# CHECK: // record top.sum0 Sum parent - addends 2 gates 31
# CHECK-NEXT: // record top.add0 Add parent top.sum0 addends 0 gates 14
# CHECK-NEXT: // record top.sum1 Sum parent - addends 2 gates 11
