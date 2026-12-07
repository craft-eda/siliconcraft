# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = const 0x5 : i3
  %2 = input "c" : i6
  %3 = macc add %0 mul %1 sext, add %2 : i6
  output "y" %3
}
# MUTATE: lower.product_const_ignored
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "c" 0
# CHECK-NEXT:   %5 = input "c" 1
# CHECK-NEXT:   %6 = input "c" 2
# CHECK-NEXT:   %7 = input "c" 3
# CHECK-NEXT:   %8 = input "c" 4
# CHECK-NEXT:   %9 = input "c" 5
# CHECK-NEXT:   %10 = xor %1, %3
# CHECK-NEXT:   %11 = and ~%1, %3
# CHECK-NEXT:   %12 = xor %2, %3
# CHECK-NEXT:   %13 = and ~%2, %3
# CHECK-NEXT:   %14 = xor %7, %11
# CHECK-NEXT:   %15 = xor %12, %14
# CHECK-NEXT:   %16 = and %7, %11
# CHECK-NEXT:   %17 = and ~%12, %14
# CHECK-NEXT:   %18 = and ~%16, ~%17
# CHECK-NEXT:   %19 = xor %8, %13
# CHECK-NEXT:   %20 = and ~%8, ~%13
# CHECK-NEXT:   %21 = xor %1, %4
# CHECK-NEXT:   %22 = xor %2, %5
# CHECK-NEXT:   %23 = and %1, %4
# CHECK-NEXT:   %24 = xor %22, %23
# CHECK-NEXT:   %25 = xor %6, %10
# CHECK-NEXT:   %26 = and %2, %5
# CHECK-NEXT:   %27 = and %22, %23
# CHECK-NEXT:   %28 = and ~%26, ~%27
# CHECK-NEXT:   %29 = xor %25, %28
# CHECK-NEXT:   %30 = xor %6, %15
# CHECK-NEXT:   %31 = and ~%6, ~%10
# CHECK-NEXT:   %32 = and %25, ~%28
# CHECK-NEXT:   %33 = and ~%31, ~%32
# CHECK-NEXT:   %34 = xor %30, %33
# CHECK-NEXT:   %35 = xor %18, %19
# CHECK-NEXT:   %36 = and %6, ~%15
# CHECK-NEXT:   %37 = and ~%30, %31
# CHECK-NEXT:   %38 = and ~%36, ~%37
# CHECK-NEXT:   %39 = and %25, ~%30
# CHECK-NEXT:   %40 = and ~%28, %39
# CHECK-NEXT:   %41 = and %38, ~%40
# CHECK-NEXT:   %42 = xor %35, %41
# CHECK-NEXT:   %43 = xor %9, %20
# CHECK-NEXT:   %44 = and ~%18, ~%19
# CHECK-NEXT:   %45 = and %35, ~%41
# CHECK-NEXT:   %46 = and ~%44, ~%45
# CHECK-NEXT:   %47 = xor %43, %46
# CHECK-NEXT:   output "y" 0 %21
# CHECK-NEXT:   output "y" 1 %24
# CHECK-NEXT:   output "y" 2 ~%29
# CHECK-NEXT:   output "y" 3 %34
# CHECK-NEXT:   output "y" 4 ~%42
# CHECK-NEXT:   output "y" 5 ~%47
# CHECK-NEXT: }
