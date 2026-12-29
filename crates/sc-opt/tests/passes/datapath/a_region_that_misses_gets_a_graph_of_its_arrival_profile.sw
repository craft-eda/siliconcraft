# RUN: word(lower),bit(datapath{profile=true})
# SDC: late_low_bits.sdc
# MUTATE: datapath.profile_ignores_arrivals
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: // candidates of top.add0: brent_kung tax_l0_f1 tax_l1_f0 tax_l1_f1 tax_l1_f2 min_size_f4 min_size_f8 ripple profile
# CHECK: // profile graph of top.add0: 29 cells, 6 levels
# CHECK: // profile: 1 regions,
