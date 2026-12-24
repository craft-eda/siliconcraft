# RUN: word(lower),bit(expand_xor,balance,rewrite,refactor,resub,dc2,fx,relax_area) knob=logic_opt.relax_area_margin:0.05 knob=logic_opt.fx_dc:true
# SDC: loose.sdc
# MUTATE: relax_area.no_skip
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "s" : i1
  %3 = add %0, %1 : i4
  %4 = mux %2, %3, %0 : i4
  output "y" %4
}
# CHECK: // SYN0939: the pass `relax_area` made no change and ran no trial map: no adder region has an operand that is all constant and the don't-care step of every `fx` is on
# CHECK-NOT: SYN0935
# CHECK: // gate NothingToApply, 0 regions ended, 0 steps, AND rows 0 -> 0
# CHECK: // unchanged by the pass: true
