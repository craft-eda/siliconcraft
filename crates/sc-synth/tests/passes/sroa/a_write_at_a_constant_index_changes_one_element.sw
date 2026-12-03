# RUN: word(sroa)
# MUTATE: sroa.swap_rows
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i3
  %2 = const 0x2 : i3
  %3 = reg "m[0:3][2:0]" %0, %4 : !array<4 x i3>
  %4 = array_inject %3, %2, %1 : !array<4 x i3>
  %5 = const 0x6 : i3
  %6 = array_get %3, %5 : i3 anchor 0
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "d" : i3
# CHECK-NEXT:   output "o" %9
# CHECK-NEXT:   %2 = const 0x2 : i3
# CHECK-NEXT:   %3 = const 0x6 : i3
# CHECK-NEXT:   %4 = reg "m[0][2:0]" %0, %4 : i3
# CHECK-NEXT:   %5 = reg "m[1][2:0]" %0, %5 : i3
# CHECK-NEXT:   %6 = reg "m[2][2:0]" %0, %1 : i3
# CHECK-NEXT:   %7 = reg "m[3][2:0]" %0, %7 : i3
# CHECK-NEXT:   %8 = array_create %4, %5, %6, %7 : !array<4 x i3>
# CHECK-NEXT:   %9 = array_get %8, %3 : i3 anchor 0
# CHECK-NEXT: }
