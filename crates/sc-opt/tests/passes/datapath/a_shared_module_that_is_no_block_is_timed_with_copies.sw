# RUN: word(lower),bit(datapath)
# SDC: block_late_one_instance.sdc
sc.word 1
module "blk" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = add %0, %1 : i8
  output "y" %2
}
module "top" {
  %0 = input "a0" : i8
  %1 = input "b0" : i8
  %2 = input "a1" : i8
  %3 = input "b1" : i8
  %4 = inst "blk" "u0" (%0, %1) : i8
  %5 = inst "blk" "u1" (%2, %3) : i8
  output "y0" %4
  output "y1" %5
}
# CHECK: OPT0235: the module `blk` is used by several instances and is no block
# CHECK: // region blk.add0 width 8 chosen: brent_kung -> kogge_stone
