# RUN: word(lower),bit(datapath) block=blk
# SDC: block_names_cell_inside.sdc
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
# CHECK: OPT0236: the trial is timed with copies: TIM0838
# CHECK: // region blk.add0 width 8
