# RUN: word(lower),bit(expand_xor,balance,rewrite,refactor,resub,dc2,fx,relax_area) knob=logic_opt.relax_area_margin:0.05 knob=logic_opt.relax_area_regions_margin:0.02
# SDC: below.sdc
# MUTATE: relax_area.regions_any_slack
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i8
  %2 = input "b" : i8
  %3 = reg "q[7:0]" %0, %5 : i8
  %4 = const 0x1 : i8
  %5 = add %3, %4 : i8
  %6 = add %1, %2 : i8
  %7 = xor %6, %2 : i8
  %8 = const 0x3 : i8
  %9 = add %7, %8 : i8
  output "q" %3
  output "y" %9
}
# CHECK: // SYN0934: the pass `relax_area` made no change: the worst slack of the trial map is 30.0 ps, below 92.5 ps (5.0 % of the clock period of 1850.0 ps)
# CHECK: // gate Missed, 0 regions ended, 0 steps, AND rows 0 -> 0
# CHECK: // regions with their own slack: 0 of 0, ended: [], don't-care step turned on: false
# CHECK: // unchanged by the pass: true
