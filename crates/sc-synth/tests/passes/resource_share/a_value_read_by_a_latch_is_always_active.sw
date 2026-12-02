# RUN: word(resource_share)
# MUTATE: resource_share.latch_not_observed
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i3
  %3 = input "d" : i3
  %4 = input "s" : i1
  %5 = input "en" : i1
  %6 = const 0x0 : i3
  %7 = add %0, %1 : i3
  %8 = add %2, %3 : i3
  %9 = mux %4, %7, %6 : i3
  %10 = mux %4, %6, %8 : i3
  %11 = latch "l[2:0]" %5, %7 : i3
  output "l" %11
  output "o1" %9
  output "o2" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i3
# CHECK-NEXT:   %3 = input "d" : i3
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = input "en" : i1
# CHECK-NEXT:   %6 = const 0x0 : i3
# CHECK-NEXT:   %7 = add %0, %1 : i3
# CHECK-NEXT:   %8 = add %2, %3 : i3
# CHECK-NEXT:   %9 = mux %4, %7, %6 : i3
# CHECK-NEXT:   %10 = mux %4, %6, %8 : i3
# CHECK-NEXT:   %11 = latch "l[2:0]" %5, %7 : i3
# CHECK-NEXT:   output "l" %11
# CHECK-NEXT:   output "o1" %9
# CHECK-NEXT:   output "o2" %10
# CHECK-NEXT: }
