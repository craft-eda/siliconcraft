# RUN: word(lower),bit(expand_xor,balance,rewrite,refactor,resub,dc2,fx,relax_area) knob=logic_opt.relax_area_margin:0.05 knob=logic_opt.relax_area_regions_margin:0.01
# SDC: below.sdc
# MUTATE: relax_area.no_own_slack
# MUTATE: relax_area.any_region
# MUTATE: relax_area.dc_with_regions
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
# CHECK: // SYN0947: the pass `relax_area` ended 1 of 2 adder regions by the slack at their own results: the worst slack of the trial map is 30.0 ps, below 92.5 ps (5.0 % of the clock period of 1850.0 ps), and these regions have at least that; 147 AND rows before and 139 after
# CHECK: // gate Regions, 1 regions ended, 6 steps, AND rows 147 -> 139
# CHECK: // regions with their own slack: 1 of 2, ended: [top.add0], don't-care step turned on: false
# CHECK: // unchanged by the pass: false
