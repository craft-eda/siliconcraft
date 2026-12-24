# RUN: word(lower),bit(dissolve_adders,expand_xor,rewrite,refactor,dc2)
# MUTATE: dissolve_adders.keep_adders
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i1
  %2 = const 0x1 : i8
  %3 = add %0, %2 : i8
  %4 = mux %1, %3, %0 : i8
  output "y" %4
}
# CHECK: sc.bit 1
# CHECK-NOT: dp_region
# CHECK-NOT: %38 =
# CHECK: output "y" 7
# CHECK-NOT: // record
