# RUN: word(lower),bit(balance,rewrite,refactor,resub,dc2,fx,relax_area) script=expand_xor,balance,rewrite,refactor,resub,dc2,fx knob=logic_opt.relax_area_margin:0.05
# SDC: loose.sdc
# MUTATE: relax_area.no_expand_xor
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
# CHECK: // gate Met, 2 regions ended, 6 steps, AND rows 50 -> 31
