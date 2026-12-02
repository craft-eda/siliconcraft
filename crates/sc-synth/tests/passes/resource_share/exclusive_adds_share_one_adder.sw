# RUN: word(resource_share)
# MUTATE: resource_share.swapped_arm
# MUTATE: resource_share.swapped_operands
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = input "s" : i1
  %5 = const 0x0 : i4
  %6 = add %0, %1 : i4
  %7 = add %2, %3 : i4
  %8 = mux %4, %6, %5 : i4
  %9 = mux %4, %5, %7 : i4
  output "o1" %8
  output "o2" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   output "o1" %9
# CHECK-NEXT:   output "o2" %10
# CHECK-NEXT:   %5 = const 0x0 : i4
# CHECK-NEXT:   %6 = mux %4, %0, %2 : i4
# CHECK-NEXT:   %7 = mux %4, %1, %3 : i4
# CHECK-NEXT:   %8 = add %6, %7 : i4
# CHECK-NEXT:   %9 = mux %4, %8, %5 : i4
# CHECK-NEXT:   %10 = mux %4, %5, %8 : i4
# CHECK-NEXT: }
