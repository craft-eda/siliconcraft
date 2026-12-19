# RUN: word(refine_undef)
# MUTATE: refine_undef.drop_record
# MUTATE: refine_undef.wrong_arm
sc.word 1
module "top" {
  %0 = input "e0" : i1
  %1 = input "d0" : i4
  %2 = input "e1" : i1
  %3 = input "d1" : i4
  %4 = mux %0, %1, %3 : i4
  %5 = icmp ne %3, %4 : i1
  %6 = and %2, %5 : i1
  %7 = undef : i4 anchor 0
  %8 = mux %6, %7, %4 : i4
  output "y" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i1
# CHECK-NEXT:   %1 = input "d0" : i4
# CHECK-NEXT:   %2 = input "e1" : i1
# CHECK-NEXT:   %3 = input "d1" : i4
# CHECK-NEXT:   %4 = mux %0, %1, %3 : i4
# CHECK-NEXT:   %5 = icmp ne %3, %4 : i1
# CHECK-NEXT:   %6 = and %2, %5 : i1
# CHECK-NEXT:   %7 = mux %6, %4, %4 : i4
# CHECK-NEXT:   output "y" %7
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = other_arm
