# RUN: word(lower),bit(expand_xor,balance,rewrite,refactor,resub,dc2,fx,relax_area) knob=logic_opt.relax_area_margin:0.05
# SDC: loose.sdc
# MUTATE: relax_area.keep_adders
# MUTATE: relax_area.no_script
# MUTATE: relax_area.no_dc
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = const 0x15 : i8
  %4 = icmp ult %0, %3 : i1
  %5 = const 0x5 : i8
  %6 = icmp eq %1, %5 : i1
  %7 = and %4, %6 : i1
  %8 = const 0x3 : i8
  %9 = add %2, %8 : i8
  %10 = mux %7, %9, %0 : i8
  output "y" %10
}
# CHECK: // SYN0935: the pass `relax_area` applied the area forms: the worst slack of the trial map is 98739.5 ps (98.74 % of the clock period of 100000.0 ps), 2 adder regions ended, 76 AND rows before and 57 after
# CHECK: // gate Met, 2 regions ended, 6 steps, AND rows 76 -> 57
# CHECK: // unchanged by the pass: false
