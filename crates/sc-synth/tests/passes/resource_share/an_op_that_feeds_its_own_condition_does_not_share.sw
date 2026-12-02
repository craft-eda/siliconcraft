# RUN: word(resource_share)
# MUTATE: resource_share.no_loop_check
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = input "u" : i1
  %5 = input "v" : i1
  %6 = const 0x0 : i4
  %7 = add %0, %1 : i4
  %8 = or_r %7 : i1
  %9 = mux %8, %7, %6 : i4
  %10 = mux %8, %2, %3 : i4
  %11 = mux %4, %9, %6 : i4
  %12 = mux %5, %10, %6 : i4
  %13 = add %2, %3 : i4
  %14 = mux %5, %6, %13 : i4
  %15 = mux %4, %6, %14 : i4
  output "o1" %11
  output "o2" %12
  output "o3" %15
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "u" : i1
# CHECK-NEXT:   %5 = input "v" : i1
# CHECK-NEXT:   %6 = const 0x0 : i4
# CHECK-NEXT:   %7 = add %0, %1 : i4
# CHECK-NEXT:   %8 = or_r %7 : i1
# CHECK-NEXT:   %9 = mux %8, %7, %6 : i4
# CHECK-NEXT:   %10 = mux %8, %2, %3 : i4
# CHECK-NEXT:   %11 = mux %4, %9, %6 : i4
# CHECK-NEXT:   %12 = mux %5, %10, %6 : i4
# CHECK-NEXT:   %13 = add %2, %3 : i4
# CHECK-NEXT:   %14 = mux %5, %6, %13 : i4
# CHECK-NEXT:   %15 = mux %4, %6, %14 : i4
# CHECK-NEXT:   output "o1" %11
# CHECK-NEXT:   output "o2" %12
# CHECK-NEXT:   output "o3" %15
# CHECK-NEXT: }
