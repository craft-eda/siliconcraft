# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i2
  %2 = input "b" : i4
  %3 = dontcare : i2
  %4 = concat %1, %3 : i4
  %5 = mux %0, %4, %2 : i4
  %6 = dontcare : i6
  %7 = slice %6, 1 : i4
  %8 = mux %0, %2, %7 : i4
  output "y" %5
  output "y2" %8
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %8 = and %1, %2
# CHECK-NEXT:   %9 = and ~%1, %6
# CHECK-NEXT:   %10 = and ~%8, ~%9
# CHECK-NEXT:   %11 = and %1, %3
# CHECK-NEXT:   %12 = and ~%1, %7
# CHECK-NEXT:   %13 = and ~%11, ~%12
# CHECK-NEXT:   output "y" 0 %4
# CHECK-NEXT:   output "y" 1 %5
# CHECK-NEXT:   output "y" 2 ~%10
# CHECK-NEXT:   output "y" 3 ~%13
# CHECK-NEXT:   output "y2" 0 %4
# CHECK-NEXT:   output "y2" 1 %5
# CHECK-NEXT:   output "y2" 2 %6
# CHECK-NEXT:   output "y2" 3 %7
# CHECK-NEXT: }
