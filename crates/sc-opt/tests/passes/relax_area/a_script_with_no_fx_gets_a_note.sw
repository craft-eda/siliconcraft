# RUN: word(lower),bit(expand_xor,balance,rewrite,relax_area) knob=logic_opt.relax_area_margin:0.05
# SDC: loose.sdc
# MUTATE: relax_area.no_fx_note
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
# CHECK: // SYN0941: the pass `relax_area` has no `fx` among the entries it runs again: the don't-care step has nowhere to run
# CHECK: // SYN0935: the pass `relax_area` applied the area forms: the worst slack of the trial map is 99309.8 ps (99.31 % of the clock period of 100000.0 ps), 2 adder regions ended, 50 AND rows before and 48 after
# CHECK: // gate Met, 2 regions ended, 2 steps, AND rows 50 -> 48
