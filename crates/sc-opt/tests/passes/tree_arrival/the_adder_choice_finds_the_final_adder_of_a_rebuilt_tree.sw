# RUN: word(lower),bit(tree_arrival{tree=true},datapath)
# SDC: late_c.sdc
# MUTATE: tree_arrival.stale_roles
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = macc add %0 mul %1, add %2 : i8
  output "y" %3
}
# CHECK: // tree: 1 regions, 1 sites, 1 rebuilt, 0 kept_no_gain, 1 checked, 0 open, 21 full adders, 7 half adders, skipped: none
# CHECK-NEXT: // tree top.sum0: dadda 4773.5 ps, planned 3531.3 ps, rebuilt
# CHECK-NEXT: // region top.add0 width 8 chosen: brent_kung -> ripple
# CHECK: // record top.add0 Add parent top.sum0 addends 0 gates 34
