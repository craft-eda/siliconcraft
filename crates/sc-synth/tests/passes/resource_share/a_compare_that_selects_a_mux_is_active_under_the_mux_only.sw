# RUN: word(resource_share)
# MUTATE: resource_share.select_not_observed
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = input "d" : i8
  %4 = input "s" : i1
  %5 = const 0x0 : i8
  %6 = icmp ult %0, %1 : i1
  %7 = icmp ult %0, %3 : i1
  %8 = mux %6, %1, %2 : i8
  %9 = mux %7, %2, %3 : i8
  %10 = mux %4, %8, %5 : i8
  %11 = mux %4, %5, %9 : i8
  output "o1" %10
  output "o2" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   %2 = input "c" : i8
# CHECK-NEXT:   %3 = input "d" : i8
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   output "o1" %10
# CHECK-NEXT:   output "o2" %11
# CHECK-NEXT:   %5 = const 0x0 : i8
# CHECK-NEXT:   %6 = mux %4, %1, %3 : i8
# CHECK-NEXT:   %7 = icmp ult %0, %6 : i1
# CHECK-NEXT:   %8 = mux %7, %1, %2 : i8
# CHECK-NEXT:   %9 = mux %7, %2, %3 : i8
# CHECK-NEXT:   %10 = mux %4, %8, %5 : i8
# CHECK-NEXT:   %11 = mux %4, %5, %9 : i8
# CHECK-NEXT: }
