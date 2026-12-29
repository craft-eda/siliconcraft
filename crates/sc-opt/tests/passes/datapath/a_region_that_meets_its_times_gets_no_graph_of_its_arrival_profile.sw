# RUN: word(lower),bit(datapath{profile=true,serial=false})
# SDC: loose.sdc
# MUTATE: datapath.profile_for_met
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: // region top.add0 width 16 kept: brent_kung -> brent_kung
# CHECK: // profile: 0 regions, 0 graphs
