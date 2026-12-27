# RUN: word(lower),bit(expand_xor,balance,rewrite,refactor,resub,dc2,fx,relax_area) knob=logic_opt.relax_area_margin:0.05 knob=logic_opt.relax_area_regions:false
# SDC: mid.sdc
# MUTATE: relax_area.margin_in_ps
# MUTATE: relax_area.no_margin
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "s" : i1
  %3 = const 0x1 : i4
  %4 = add %0, %3 : i4
  %5 = add %1, %3 : i4
  %6 = xor %4, %5 : i4
  %7 = mux %2, %6, %0 : i4
  %8 = and %7, %1 : i4
  output "y" %8
}
# CHECK: // SYN0934: the pass `relax_area` made no change: the worst slack of the trial map is 21.0 ps, below 33.0 ps (5.0 % of the clock period of 660.0 ps)
# CHECK: // gate Missed, 0 regions ended, 0 steps, AND rows 0 -> 0
# CHECK: // unchanged by the pass: true
