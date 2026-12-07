# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i1
  %1 = input "b" : i3
  %2 = sext %0 : i4
  %3 = sext %1 : i4
  %4 = mul %2, %3 : i4
  output "y" %4
}
# MUTATE: lower.product_ext_ignored
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "b" 0
# CHECK-NEXT:   %3 = input "b" 1
# CHECK-NEXT:   %4 = input "b" 2
# CHECK-NEXT:   %5 = and %1, %2
# CHECK-NEXT:   %6 = and %1, %3
# CHECK-NEXT:   %7 = and %1, %4
# CHECK-NEXT:   %8 = xor %5, %6
# CHECK-NEXT:   %9 = and ~%5, ~%6
# CHECK-NEXT:   %10 = xor %7, %9
# CHECK-NEXT:   %11 = and ~%7, %9
# CHECK-NEXT:   %12 = and ~%7, ~%11
# CHECK-NEXT:   output "y" 0 %5
# CHECK-NEXT:   output "y" 1 %8
# CHECK-NEXT:   output "y" 2 ~%10
# CHECK-NEXT:   output "y" 3 %12
# CHECK-NEXT: }
