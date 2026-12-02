# RUN: word(resource_share)
# MUTATE: resource_share.overlap_shares
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = input "s" : i1
  %5 = input "t" : i1
  %6 = const 0x0 : i4
  %7 = add %0, %1 : i4
  %8 = add %2, %3 : i4
  %9 = mux %4, %7, %6 : i4
  %10 = mux %5, %8, %6 : i4
  output "o1" %9
  output "o2" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = input "t" : i1
# CHECK-NEXT:   %6 = const 0x0 : i4
# CHECK-NEXT:   %7 = add %0, %1 : i4
# CHECK-NEXT:   %8 = add %2, %3 : i4
# CHECK-NEXT:   %9 = mux %4, %7, %6 : i4
# CHECK-NEXT:   %10 = mux %5, %8, %6 : i4
# CHECK-NEXT:   output "o1" %9
# CHECK-NEXT:   output "o2" %10
# CHECK-NEXT: }
