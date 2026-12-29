# RUN: word(lower),bit(datapath)
# SDC: loose.sdc
# MUTATE: datapath.shared_full_area
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = input "b2" : i16
  %3 = extract %1, 1 : i15
  %4 = extract %2, 0 : i1
  %5 = concat %3, %4 : i16
  %6 = add %0, %1 : i16
  %7 = add %0, %5 : i16
  output "y" %6
  output "y2" %7
}
# CHECK: // region top.add0 width 16 kept: brent_kung -> brent_kung
# CHECK: // region top.add1 width 16 kept: brent_kung -> brent_kung
