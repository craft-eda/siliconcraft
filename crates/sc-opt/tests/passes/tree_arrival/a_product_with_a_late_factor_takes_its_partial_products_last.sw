# RUN: word(lower),bit(tree_arrival{tree=true})
# SDC: late_b.sdc
# MUTATE: tree_arrival.arrivals_ignored
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = macc add %0 mul %1, add %2 : i8
  output "y" %3
}
# CHECK: // tree: 1 regions, 1 sites, 1 rebuilt, 0 kept_no_gain, 1 checked, 0 open, 21 full adders, 7 half adders, skipped: none
# CHECK-NEXT: // tree top.sum0: dadda 5588.5 ps, planned 5399.5 ps, rebuilt
# CHECK: // depth from input a: 14
# CHECK-NEXT: // depth from input b: 14
# CHECK-NEXT: // depth from input c: 13
