# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i2
  %2 = sext %0 : i6
  %3 = sext %1 : i6
  %4 = mul %2, %3 : i6
  output "y" %4
}
# MUTATE: lower.product_ext_ignored
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "b" 0
# CHECK-NEXT:   %5 = input "b" 1
# CHECK-NEXT:   %6 = and %1, %4
# CHECK-NEXT:   %7 = and %1, %5
# CHECK-NEXT:   %8 = and %2, %4
# CHECK-NEXT:   %9 = and %2, %5
# CHECK-NEXT:   %10 = and %3, %4
# CHECK-NEXT:   %11 = and %3, %5
# CHECK-NEXT:   %12 = xor %7, %8
# CHECK-NEXT:   %13 = and ~%7, %8
# CHECK-NEXT:   %14 = xor %9, %10
# CHECK-NEXT:   %15 = and %9, %10
# CHECK-NEXT:   %16 = xor %13, %14
# CHECK-NEXT:   %17 = xor %12, %16
# CHECK-NEXT:   %18 = xor %11, %15
# CHECK-NEXT:   %19 = and %13, ~%14
# CHECK-NEXT:   %20 = and ~%12, ~%16
# CHECK-NEXT:   %21 = and ~%19, ~%20
# CHECK-NEXT:   %22 = xor %18, %21
# CHECK-NEXT:   %23 = and %11, ~%15
# CHECK-NEXT:   %24 = and ~%18, %19
# CHECK-NEXT:   %25 = and ~%23, ~%24
# CHECK-NEXT:   %26 = and ~%16, ~%18
# CHECK-NEXT:   %27 = and ~%12, %26
# CHECK-NEXT:   %28 = and %25, ~%27
# CHECK-NEXT:   output "y" 0 %6
# CHECK-NEXT:   output "y" 1 %12
# CHECK-NEXT:   output "y" 2 %17
# CHECK-NEXT:   output "y" 3 %22
# CHECK-NEXT:   output "y" 4 %28
# CHECK-NEXT:   output "y" 5 %28
# CHECK-NEXT: }
