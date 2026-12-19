# RUN: word(refine_undef)
# MUTATE: refine_undef.keep_freeze
# MUTATE: refine_undef.freeze_is_zero
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i2
  %2 = freeze %1 : i2
  %3 = freeze %2 : i2
  %4 = undef : i2 anchor 0
  %5 = mux %0, %3, %4 : i2
  %6 = freeze %5 : i2
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "s" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = mux %0, %1, %1 : i2
# CHECK-NEXT:   output "o" %2
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = other_arm
