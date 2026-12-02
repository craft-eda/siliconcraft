# RUN: word(resource_share)
# MUTATE: resource_share.no_taint_check
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = input "s" : i1
  %5 = input "e" : i4
  %6 = const 0x0 : i4
  %7 = add %0, %1 : i4
  %8 = add %2, %3 : i4
  %9 = icmp ult %7, %5 : i1
  %10 = sub %0, %2 : i4
  %11 = sub %1, %3 : i4
  %12 = mux %9, %10, %6 : i4
  %13 = mux %9, %6, %11 : i4
  %14 = or %12, %13 : i4
  %15 = mux %4, %14, %6 : i4
  %16 = mux %4, %7, %8 : i4
  output "o" %15
  output "r" %16
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = input "e" : i4
# CHECK-NEXT:   output "o" %16
# CHECK-NEXT:   output "r" %17
# CHECK-NEXT:   %6 = const 0x0 : i4
# CHECK-NEXT:   %7 = mux %4, %0, %2 : i4
# CHECK-NEXT:   %8 = mux %4, %1, %3 : i4
# CHECK-NEXT:   %9 = add %7, %8 : i4
# CHECK-NEXT:   %10 = icmp ult %9, %5 : i1
# CHECK-NEXT:   %11 = sub %0, %2 : i4
# CHECK-NEXT:   %12 = sub %1, %3 : i4
# CHECK-NEXT:   %13 = mux %10, %11, %6 : i4
# CHECK-NEXT:   %14 = mux %10, %6, %12 : i4
# CHECK-NEXT:   %15 = or %13, %14 : i4
# CHECK-NEXT:   %16 = mux %4, %15, %6 : i4
# CHECK-NEXT:   %17 = mux %4, %9, %9 : i4
# CHECK-NEXT: }
