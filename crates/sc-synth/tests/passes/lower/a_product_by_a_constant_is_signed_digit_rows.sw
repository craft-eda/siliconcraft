# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i6
  %1 = const 0x1b : i6
  %2 = mul %0, %1 : i6
  output "y" %2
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
# CHECK-NEXT:   %8 = and ~%1, ~%3
# CHECK-NEXT:   %9 = xor %2, %4
# CHECK-NEXT:   %10 = and ~%2, ~%4
# CHECK-NEXT:   %11 = xor %3, %5
# CHECK-NEXT:   %12 = and ~%3, ~%5
# CHECK-NEXT:   %13 = xor %4, %6
# CHECK-NEXT:   %14 = xor %1, %13
# CHECK-NEXT:   %15 = and ~%4, ~%6
# CHECK-NEXT:   %16 = and %1, %13
# CHECK-NEXT:   %17 = and ~%15, ~%16
# CHECK-NEXT:   %18 = xor %1, %2
# CHECK-NEXT:   %19 = and ~%1, ~%2
# CHECK-NEXT:   %20 = xor %7, %19
# CHECK-NEXT:   %21 = xor %8, %9
# CHECK-NEXT:   %22 = and ~%7, %19
# CHECK-NEXT:   %23 = and ~%7, ~%22
# CHECK-NEXT:   %24 = xor %21, %23
# CHECK-NEXT:   %25 = xor %10, %11
# CHECK-NEXT:   %26 = and %8, %9
# CHECK-NEXT:   %27 = and %7, %21
# CHECK-NEXT:   %28 = and ~%26, ~%27
# CHECK-NEXT:   %29 = and ~%7, %21
# CHECK-NEXT:   %30 = and %19, %29
# CHECK-NEXT:   %31 = and %28, ~%30
# CHECK-NEXT:   %32 = xor %25, %31
# CHECK-NEXT:   %33 = xor %12, %14
# CHECK-NEXT:   %34 = and %10, %11
# CHECK-NEXT:   %35 = and %25, ~%31
# CHECK-NEXT:   %36 = and ~%34, ~%35
# CHECK-NEXT:   %37 = xor %33, %36
# CHECK-NEXT:   output "y" 0 %1
# CHECK-NEXT:   output "y" 1 %18
# CHECK-NEXT:   output "y" 2 ~%20
# CHECK-NEXT:   output "y" 3 ~%24
# CHECK-NEXT:   output "y" 4 ~%32
# CHECK-NEXT:   output "y" 5 ~%37
# CHECK-NEXT: }
