# RUN: word(lower),bit(datapath{corners=true,serial=false})
# SDC: loose.sdc
# MUTATE: datapath.no_corners
sc.word 1
module "top" {
  %0 = input "a" : i34
  %1 = input "b" : i34
  %2 = add %0, %1 : i34
  output "y" %2
}
# CHECK: // region top.add0 width 34 kept: brent_kung -> brent_kung
# CHECK: // candidates of top.add0: brent_kung sklansky kogge_stone
