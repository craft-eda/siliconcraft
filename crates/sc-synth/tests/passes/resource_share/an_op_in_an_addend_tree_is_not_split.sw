# RUN: word(resource_share)
# MUTATE: resource_share.splits_addend_tree
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = input "d" : i8
  %4 = input "s" : i1
  %5 = mul %0, %1 : i8
  %6 = add %5, %2 : i8
  %7 = add %2, %3 : i8
  %8 = mux %4, %6, %7 : i8
  output "o" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   %2 = input "c" : i8
# CHECK-NEXT:   %3 = input "d" : i8
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = mul %0, %1 : i8
# CHECK-NEXT:   %6 = add %5, %2 : i8
# CHECK-NEXT:   %7 = add %2, %3 : i8
# CHECK-NEXT:   %8 = mux %4, %6, %7 : i8
# CHECK-NEXT:   output "o" %8
# CHECK-NEXT: }
