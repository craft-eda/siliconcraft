# RUN: word(refine_undef,lower)
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i4
  %2 = undef : i4 anchor 0
  %3 = mux %0, %1, %2 : i4
  %4 = mux %0, %2, %1 : i4
  output "f" %3
  output "r" %4
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "s" 0
# CHECK-NEXT:   %2 = input "a" 0
# CHECK-NEXT:   %3 = input "a" 1
# CHECK-NEXT:   %4 = input "a" 2
# CHECK-NEXT:   %5 = input "a" 3
# CHECK-NEXT:   %6 = and %1, %2
# CHECK-NEXT:   %7 = and %1, %3
# CHECK-NEXT:   %8 = and %1, %4
# CHECK-NEXT:   %9 = and %1, %5
# CHECK-NEXT:   %10 = and ~%1, %2
# CHECK-NEXT:   %11 = and ~%1, %3
# CHECK-NEXT:   %12 = and ~%1, %4
# CHECK-NEXT:   %13 = and ~%1, %5
# CHECK-NEXT:   output "f" 0 %6
# CHECK-NEXT:   output "f" 1 %7
# CHECK-NEXT:   output "f" 2 %8
# CHECK-NEXT:   output "f" 3 %9
# CHECK-NEXT:   output "r" 0 %10
# CHECK-NEXT:   output "r" 1 %11
# CHECK-NEXT:   output "r" 2 %12
# CHECK-NEXT:   output "r" 3 %13
# CHECK-NEXT: }
