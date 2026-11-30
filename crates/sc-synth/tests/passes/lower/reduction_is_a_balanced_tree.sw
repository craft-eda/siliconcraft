# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = and_r %0 : i1
  %2 = xor_r %0 : i1
  output "all" %1
  output "par" %2
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %9 = and %1, %2
# CHECK-NEXT:   %10 = and %3, %4
# CHECK-NEXT:   %11 = and %5, %6
# CHECK-NEXT:   %12 = and %7, %8
# CHECK-NEXT:   %13 = and %9, %10
# CHECK-NEXT:   %14 = and %11, %12
# CHECK-NEXT:   %15 = and %13, %14
# CHECK-NEXT:   %16 = xor %1, %2
# CHECK-NEXT:   %17 = xor %3, %4
# CHECK-NEXT:   %18 = xor %5, %6
# CHECK-NEXT:   %19 = xor %7, %8
# CHECK-NEXT:   %20 = xor %16, %17
# CHECK-NEXT:   %21 = xor %18, %19
# CHECK-NEXT:   %22 = xor %20, %21
# CHECK-NEXT:   output "all" 0 %15
# CHECK-NEXT:   output "par" 0 %22
# CHECK-NEXT: }
