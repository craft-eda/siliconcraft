# RUN: word(refine_undef)
# MUTATE: refine_undef.both_arms
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = undef : i2 anchor 0
  %2 = undef : i2 anchor 1
  %3 = mux %0, %1, %2 : i2
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "s" : i1
# CHECK-NEXT:   output "o" %2
# CHECK-NEXT:   %1 = const 0x0 : i2
# CHECK-NEXT:   %2 = mux %0, %1, %1 : i2
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = const 0x0 : i2
# CHECK-NEXT: // undef: top anchor 1 = const 0x0 : i2
