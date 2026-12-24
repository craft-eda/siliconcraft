# RUN: word(lower),bit(expand_xor,balance,rewrite,refactor,resub,dc2,fx,relax_area) knob=logic_opt.relax_area_margin:0.05
# SDC: loose.sdc
# MUTATE: relax_area.keep_adders
sc.word 1
module "blk" {
  %0 = input "a" : i8
  %1 = const 0x1 : i8
  %2 = add %0, %1 : i8
  output "y" %2
}
module "top" {
  %0 = input "a0" : i8
  %1 = input "a1" : i8
  %2 = inst "blk" "u0" (%0) : i8
  %3 = inst "blk" "u1" (%1) : i8
  output "y0" %2
  output "y1" %3
}
# CHECK: OPT0235: the module `blk` is used by several instances and is no block
# CHECK: // SYN0935: the pass `relax_area` applied the area forms: the worst slack of the trial map is 99249.1 ps (99.25 % of the clock period of 100000.0 ps), 1 adder regions ended, 29 AND rows before and 21 after
# CHECK: // gate Met, 1 regions ended, 6 steps, AND rows 29 -> 21
