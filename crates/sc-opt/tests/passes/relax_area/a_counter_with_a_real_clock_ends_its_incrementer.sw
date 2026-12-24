# RUN: word(lower),bit(expand_xor,balance,rewrite,refactor,resub,dc2,fx,relax_area) knob=logic_opt.relax_area_margin:0.05
# SDC: clocked.sdc
# MUTATE: relax_area.keep_adders
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = reg "q[7:0]" %0, %3 : i8
  %2 = const 0x1 : i8
  %3 = add %1, %2 : i8
  output "q" %1
}
# CHECK: // SYN0935: the pass `relax_area` applied the area forms: the worst slack of the trial map is 98824.4 ps (98.82 % of the clock period of 100000.0 ps), 1 adder regions ended, 29 AND rows before and 21 after
# CHECK: // gate Met, 1 regions ended, 6 steps, AND rows 29 -> 21
