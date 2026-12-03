# RUN: word(sroa)
# MUTATE: sroa.swap_rows
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i8
  %2 = reg "m[0:3][1:0]" %0, %7 : !array<4 x i2>
  %3 = const 0x0 : i2
  %4 = const 0x3 : i2
  %5 = array_get %2, %3 : i2 anchor 0
  %6 = array_get %2, %4 : i2 anchor 1
  %7 = bitcast %1 : !array<4 x i2>
  output "first" %5
  output "last" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "d" : i8
# CHECK-NEXT:   output "first" %4
# CHECK-NEXT:   output "last" %7
# CHECK-NEXT:   %2 = const 0x0 : i2
# CHECK-NEXT:   %3 = const 0x3 : i2
# CHECK-NEXT:   %4 = reg "m[0][1:0]" %0, %8 : i2
# CHECK-NEXT:   %5 = reg "m[1][1:0]" %0, %9 : i2
# CHECK-NEXT:   %6 = reg "m[2][1:0]" %0, %10 : i2
# CHECK-NEXT:   %7 = reg "m[3][1:0]" %0, %11 : i2
# CHECK-NEXT:   %8 = extract %1, 0 : i2
# CHECK-NEXT:   %9 = extract %1, 2 : i2
# CHECK-NEXT:   %10 = extract %1, 4 : i2
# CHECK-NEXT:   %11 = extract %1, 6 : i2
# CHECK-NEXT: }
