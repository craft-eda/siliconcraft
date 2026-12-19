# RUN: word(refine_undef,lower)
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i2
  %2 = input "b" : i4
  %3 = undef : i2 anchor 0
  %4 = concat %1, %3 : i4
  %5 = mux %0, %4, %2 : i4
  %6 = undef : i6 anchor 1
  %7 = extract %6, 1 : i4
  %8 = mux %0, %2, %7 : i4
  output "y" %5
  output "y2" %8
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "s" 0
# CHECK-NEXT:   %2 = input "a" 0
# CHECK-NEXT:   %3 = input "a" 1
# CHECK-NEXT:   %4 = input "b" 0
# CHECK-NEXT:   %5 = input "b" 1
# CHECK-NEXT:   %6 = input "b" 2
# CHECK-NEXT:   %7 = input "b" 3
# CHECK-NEXT:   %8 = and ~%1, %4
# CHECK-NEXT:   %9 = and ~%1, %5
# CHECK-NEXT:   %10 = and %1, %2
# CHECK-NEXT:   %11 = and ~%1, %6
# CHECK-NEXT:   %12 = and ~%10, ~%11
# CHECK-NEXT:   %13 = and %1, %3
# CHECK-NEXT:   %14 = and ~%1, %7
# CHECK-NEXT:   %15 = and ~%13, ~%14
# CHECK-NEXT:   %16 = and %1, %4
# CHECK-NEXT:   %17 = and %1, %5
# CHECK-NEXT:   %18 = and %1, %6
# CHECK-NEXT:   %19 = and %1, %7
# CHECK-NEXT:   output "y" 0 %8
# CHECK-NEXT:   output "y" 1 %9
# CHECK-NEXT:   output "y" 2 ~%12
# CHECK-NEXT:   output "y" 3 ~%15
# CHECK-NEXT:   output "y2" 0 %16
# CHECK-NEXT:   output "y2" 1 %17
# CHECK-NEXT:   output "y2" 2 %18
# CHECK-NEXT:   output "y2" 3 %19
# CHECK-NEXT: }
