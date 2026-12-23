# RUN: word(lower),bit(datapath) block=outer block=inner
# SDC: block_late_one_instance.sdc
sc.word 1
module "inner" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = add %0, %1 : i8
  output "y" %2
}
module "outer" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = inst "inner" "i0" (%0, %1) : i8
  %3 = inst "inner" "i1" (%1, %0) : i8
  %4 = add %2, %3 : i8
  output "y" %4
}
module "top" {
  %0 = input "a0" : i8
  %1 = input "b0" : i8
  %2 = input "a1" : i8
  %3 = input "b1" : i8
  %4 = inst "outer" "u0" (%0, %1) : i8
  %5 = inst "outer" "u1" (%2, %3) : i8
  output "y0" %4
  output "y1" %5
}
# CHECK: OPT0237: the block `inner` lies in the block `outer`
