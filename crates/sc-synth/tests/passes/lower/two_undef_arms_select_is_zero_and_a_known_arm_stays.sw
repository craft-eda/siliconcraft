# RUN: word(refine_undef,lower)
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = undef : i3 anchor 0
  %2 = undef : i3 anchor 1
  %3 = mux %0, %1, %2 : i3
  %4 = const 0x0 : i3
  %5 = input "a" : i3
  %6 = mux %0, %5, %4 : i3
  %7 = input "a2" : i3
  %8 = mux %0, %7, %3 : i3
  output "both" %3
  output "known" %6
  output "outer" %8
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "s" 0
# CHECK-NEXT:   %2 = input "a" 0
# CHECK-NEXT:   %3 = input "a" 1
# CHECK-NEXT:   %4 = input "a" 2
# CHECK-NEXT:   %5 = input "a2" 0
# CHECK-NEXT:   %6 = input "a2" 1
# CHECK-NEXT:   %7 = input "a2" 2
# CHECK-NEXT:   %8 = and %1, %2
# CHECK-NEXT:   %9 = and %1, %3
# CHECK-NEXT:   %10 = and %1, %4
# CHECK-NEXT:   %11 = and %1, %5
# CHECK-NEXT:   %12 = and %1, %6
# CHECK-NEXT:   %13 = and %1, %7
# CHECK-NEXT:   output "both" 0 %0
# CHECK-NEXT:   output "both" 1 %0
# CHECK-NEXT:   output "both" 2 %0
# CHECK-NEXT:   output "known" 0 %8
# CHECK-NEXT:   output "known" 1 %9
# CHECK-NEXT:   output "known" 2 %10
# CHECK-NEXT:   output "outer" 0 %11
# CHECK-NEXT:   output "outer" 1 %12
# CHECK-NEXT:   output "outer" 2 %13
# CHECK-NEXT: }
