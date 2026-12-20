# RUN: word(lower),bit(datapath{profile=true,profile_max_width=8})
# SDC: late_low_bits.sdc
# MUTATE: datapath.profile_any_width
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: // OPT0155: 1 adder regions miss a required time with every candidate and are too wide for a graph of their arrival profile (more than 8 positions); the first is top.add0 with 16 positions
# CHECK: // profile: 0 regions, 0 graphs
