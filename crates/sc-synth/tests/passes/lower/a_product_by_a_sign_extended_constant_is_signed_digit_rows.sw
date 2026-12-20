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
# CHECK-NEXT:   %8 = and ~%1, %3
# CHECK-NEXT:   %9 = xor %2, %4
# CHECK-NEXT:   %10 = and ~%2, %4
# CHECK-NEXT:   %11 = xor %3, %5
# CHECK-NEXT:   %12 = and ~%3, %5
# CHECK-NEXT:   %13 = xor %4, %6
# CHECK-NEXT:   %14 = and ~%4, %6
# CHECK-NEXT:   %15 = xor %8, %9
# CHECK-NEXT:   %16 = xor %7, %15
# CHECK-NEXT:   %17 = xor %10, %11
# CHECK-NEXT:   %18 = and %8, ~%9
# CHECK-NEXT:   %19 = and ~%7, ~%15
# CHECK-NEXT:   %20 = and ~%18, ~%19
# CHECK-NEXT:   %21 = and %7, ~%15
# CHECK-NEXT:   %22 = xor %17, %20
# CHECK-NEXT:   %23 = xor %12, %13
# CHECK-NEXT:   %24 = and %10, ~%11
# CHECK-NEXT:   %25 = and ~%17, ~%20
# CHECK-NEXT:   %26 = and ~%24, ~%25
# CHECK-NEXT:   %27 = xor %23, %26
# CHECK-NEXT:   output "y" 0 %1
# CHECK-NEXT:   output "y" 1 %2
# CHECK-NEXT:   output "y" 2 %7
# CHECK-NEXT:   output "y" 3 %16
# CHECK-NEXT:   output "y" 4 %22
# CHECK-NEXT:   output "y" 5 %27
# CHECK-NEXT: }
