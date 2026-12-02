# RUN: word(resource_share)
# MUTATE: resource_share.clock_gate_not_observed
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = input "d" : i8
  %4 = input "s" : i1
  %5 = input "clk" : i1
  %6 = input "te" : i1
  %7 = const 0x0 : i1
  %8 = icmp ult %0, %1 : i1
  %9 = icmp ult %0, %3 : i1
  %10 = mux %4, %8, %7 : i1
  %11 = mux %4, %7, %9 : i1
  %12 = clock_gate "g" %5, %8, %6 : i1
  output "g" %12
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
# CHECK-NEXT:   %5 = input "clk" : i1
# CHECK-NEXT:   %6 = input "te" : i1
# CHECK-NEXT:   %7 = const 0x0 : i1
# CHECK-NEXT:   %8 = icmp ult %0, %1 : i1
# CHECK-NEXT:   %9 = icmp ult %0, %3 : i1
# CHECK-NEXT:   %10 = mux %4, %8, %7 : i1
# CHECK-NEXT:   %11 = mux %4, %7, %9 : i1
# CHECK-NEXT:   %12 = clock_gate "g" %5, %8, %6 : i1
# CHECK-NEXT:   output "g" %12
# CHECK-NEXT:   output "o1" %10
# CHECK-NEXT:   output "o2" %11
# CHECK-NEXT: }
