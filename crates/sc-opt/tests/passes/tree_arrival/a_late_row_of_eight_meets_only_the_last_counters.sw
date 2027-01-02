# RUN: word(lower),bit(tree_arrival{tree=true})
# SDC: late_h.sdc
# MUTATE: tree_arrival.arrivals_ignored
# MUTATE: tree_arrival.by_index
# MUTATE: tree_arrival.sum_carry_swapped
# MUTATE: tree_arrival.counter_dropped
# MUTATE: tree_arrival.check_skipped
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
# CHECK: // tree: 1 regions, 1 sites, 1 rebuilt, 0 kept_no_gain, 1 checked, 0 open, 42 full adders, 2 half adders, skipped: none
# CHECK-NEXT: // tree top.sum0: dadda 4773.5 ps, planned 3591.2 ps, rebuilt
# CHECK: // depth from input a: 22
# CHECK: // depth from input g: 20
# CHECK-NEXT: // depth from input h: 10
