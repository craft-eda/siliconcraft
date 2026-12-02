# RUN: word(resource_share)
# MUTATE: resource_share.output_not_observed
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = input "s" : i1
  %5 = add %0, %1 : i4
  %6 = add %2, %3 : i4
  %7 = mux %4, %5, %0 : i4
  %8 = mux %4, %0, %6 : i4
  output "x" %5
  output "o1" %7
  output "o2" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = add %0, %1 : i4
# CHECK-NEXT:   %6 = add %2, %3 : i4
# CHECK-NEXT:   %7 = mux %4, %5, %0 : i4
# CHECK-NEXT:   %8 = mux %4, %0, %6 : i4
# CHECK-NEXT:   output "x" %5
# CHECK-NEXT:   output "o1" %7
# CHECK-NEXT:   output "o2" %8
# CHECK-NEXT: }
