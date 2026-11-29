# RUN: word(canonicalize)
# MUTATE: fold.min_max_arms
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = icmp ult %0, %1 : i1
  %3 = icmp ult %1, %0 : i1
  %4 = icmp uge %0, %1 : i1
  %5 = icmp ugt %1, %0 : i1
  %6 = mux %2, %0, %1 : i3
  %7 = mux %3, %1, %0 : i3
  %8 = mux %2, %1, %0 : i3
  %9 = mux %3, %0, %1 : i3
  %10 = mux %4, %1, %0 : i3
  %11 = mux %5, %1, %0 : i3
  output "o0" %6
  output "o1" %7
  output "o2" %8
  output "o3" %9
  output "o4" %10
  output "o5" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = icmp ult %0, %1 : i1
# CHECK-NEXT:   %3 = mux %2, %0, %1 : i3
# CHECK-NEXT:   %4 = mux %2, %1, %0 : i3
# CHECK-NEXT:   output "o0" %3
# CHECK-NEXT:   output "o1" %3
# CHECK-NEXT:   output "o2" %4
# CHECK-NEXT:   output "o3" %4
# CHECK-NEXT:   output "o4" %3
# CHECK-NEXT:   output "o5" %4
# CHECK-NEXT: }
