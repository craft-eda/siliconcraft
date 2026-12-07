# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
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
# CHECK-NEXT:   %6 = input "b" 2
# CHECK-NEXT:   %7 = and %1, %4
# CHECK-NEXT:   %8 = and %1, %5
# CHECK-NEXT:   %9 = and %1, %6
# CHECK-NEXT:   %10 = and %2, %4
# CHECK-NEXT:   %11 = and %2, %5
# CHECK-NEXT:   %12 = and %2, %6
# CHECK-NEXT:   %13 = and %3, %4
# CHECK-NEXT:   %14 = and %3, %5
# CHECK-NEXT:   %15 = and %3, %6
# CHECK-NEXT:   %16 = xor %9, %11
# CHECK-NEXT:   %17 = and ~%9, %11
# CHECK-NEXT:   %18 = xor %12, %14
# CHECK-NEXT:   %19 = and %12, %14
# CHECK-NEXT:   %20 = xor %8, %10
# CHECK-NEXT:   %21 = xor %13, %16
# CHECK-NEXT:   %22 = and %8, %10
# CHECK-NEXT:   %23 = xor %21, %22
# CHECK-NEXT:   %24 = xor %17, %18
# CHECK-NEXT:   %25 = and ~%13, ~%16
# CHECK-NEXT:   %26 = and %21, %22
# CHECK-NEXT:   %27 = and ~%25, ~%26
# CHECK-NEXT:   %28 = xor %24, %27
# CHECK-NEXT:   %29 = xor %15, %19
# CHECK-NEXT:   %30 = and %17, ~%18
# CHECK-NEXT:   %31 = and ~%24, %25
# CHECK-NEXT:   %32 = and ~%30, ~%31
# CHECK-NEXT:   %33 = and %21, ~%24
# CHECK-NEXT:   %34 = and %22, %33
# CHECK-NEXT:   %35 = and %32, ~%34
# CHECK-NEXT:   %36 = xor %29, %35
# CHECK-NEXT:   %37 = and %15, ~%19
# CHECK-NEXT:   %38 = and ~%29, ~%35
# CHECK-NEXT:   %39 = and ~%37, ~%38
# CHECK-NEXT:   output "y" 0 %7
# CHECK-NEXT:   output "y" 1 %20
# CHECK-NEXT:   output "y" 2 %23
# CHECK-NEXT:   output "y" 3 %28
# CHECK-NEXT:   output "y" 4 %36
# CHECK-NEXT:   output "y" 5 %39
# CHECK-NEXT: }
