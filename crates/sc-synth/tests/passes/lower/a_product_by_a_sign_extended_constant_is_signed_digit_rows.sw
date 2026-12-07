# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i6
  %1 = const 0x5 : i3
  %2 = sext %1 : i6
  %3 = mul %0, %2 : i6
  output "y" %3
}
# MUTATE: lower.product_const_ignored
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "a" 3
# CHECK-NEXT:   %5 = input "a" 4
# CHECK-NEXT:   %6 = input "a" 5
# CHECK-NEXT:   %7 = xor %1, %3
# CHECK-NEXT:   %8 = xor %2, %4
# CHECK-NEXT:   %9 = and ~%1, %3
# CHECK-NEXT:   %10 = and %2, ~%7
# CHECK-NEXT:   %11 = and ~%9, ~%10
# CHECK-NEXT:   %12 = and ~%2, ~%7
# CHECK-NEXT:   %13 = and %11, ~%12
# CHECK-NEXT:   %14 = xor %8, %13
# CHECK-NEXT:   %15 = xor %3, %5
# CHECK-NEXT:   %16 = and ~%2, %4
# CHECK-NEXT:   %17 = and ~%8, ~%13
# CHECK-NEXT:   %18 = and ~%16, ~%17
# CHECK-NEXT:   %19 = xor %15, %18
# CHECK-NEXT:   %20 = xor %4, %6
# CHECK-NEXT:   %21 = and ~%3, %5
# CHECK-NEXT:   %22 = and ~%15, %16
# CHECK-NEXT:   %23 = and ~%21, ~%22
# CHECK-NEXT:   %24 = and ~%8, ~%15
# CHECK-NEXT:   %25 = and ~%13, %24
# CHECK-NEXT:   %26 = and %23, ~%25
# CHECK-NEXT:   %27 = xor %20, %26
# CHECK-NEXT:   output "y" 0 %1
# CHECK-NEXT:   output "y" 1 %2
# CHECK-NEXT:   output "y" 2 %7
# CHECK-NEXT:   output "y" 3 %14
# CHECK-NEXT:   output "y" 4 %19
# CHECK-NEXT:   output "y" 5 %27
# CHECK-NEXT: }
