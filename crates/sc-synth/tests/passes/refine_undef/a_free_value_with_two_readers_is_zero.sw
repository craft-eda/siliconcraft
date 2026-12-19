# RUN: word(refine_undef)
# MUTATE: refine_undef.shared_other_arm
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i2
  %2 = input "b" : i2
  %3 = undef : i2 anchor 0
  %4 = mux %0, %1, %3 : i2
  %5 = mux %0, %2, %3 : i2
  output "o" %4
  output "p" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "s" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "b" : i2
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT:   output "p" %5
# CHECK-NEXT:   %3 = const 0x0 : i2
# CHECK-NEXT:   %4 = mux %0, %1, %3 : i2
# CHECK-NEXT:   %5 = mux %0, %2, %3 : i2
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = const 0x0 : i2
