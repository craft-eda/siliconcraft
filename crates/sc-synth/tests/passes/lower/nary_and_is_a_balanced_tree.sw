# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "i0" : i1
  %1 = input "i1" : i1
  %2 = input "i2" : i1
  %3 = input "i3" : i1
  %4 = input "i4" : i1
  %5 = input "i5" : i1
  %6 = input "i6" : i1
  %7 = and %0, %1, %2, %3, %4, %5, %6 : i1
  output "y" %7
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %8 = and %1, %2
# CHECK-NEXT:   %9 = and %3, %4
# CHECK-NEXT:   %10 = and %5, %6
# CHECK-NEXT:   %11 = and %7, %8
# CHECK-NEXT:   %12 = and %9, %10
# CHECK-NEXT:   %13 = and %11, %12
# CHECK-NEXT:   output "y" 0 %13
# CHECK-NEXT: }
