# RUN: word(refine_undef)
# MUTATE: refine_undef.drop_record
# MUTATE: refine_undef.wrong_arm
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i3
  %2 = undef : i3 anchor 0
  %3 = mux %0, %1, %2 : i3
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "s" : i1
# CHECK-NEXT:   %1 = input "a" : i3
# CHECK-NEXT:   %2 = mux %0, %1, %1 : i3
# CHECK-NEXT:   output "o" %2
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = other_arm
