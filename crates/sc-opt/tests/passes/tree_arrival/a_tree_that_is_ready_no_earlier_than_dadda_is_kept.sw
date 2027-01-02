# RUN: word(lower),bit(tree_arrival{tree=true})
# SDC: equal.sdc
# MUTATE: tree_arrival.no_judgement
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i2
  %3 = macc add %0, add %1, add %2 : i2
  output "y" %3
}
# CHECK: // tree: 1 regions, 1 sites, 0 rebuilt, 1 kept_no_gain, 0 checked, 0 open, 0 full adders, 0 half adders, skipped: none
# CHECK-NEXT: // tree top.sum0: dadda 705.1 ps, planned 705.1 ps, kept
