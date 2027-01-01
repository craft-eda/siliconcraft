# RUN: word(flatten_array_reg)
# MUTATE: flatten_array_reg.slot_major
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "r" : i2
  %3 = input "s" : i1
  %4 = input "d" : i4
  %5 = input "ra" : i2
  %6 = reg "m[3:0][0:1][3:0]" %0, %11 en %1 : !array<4 x i8>
  %7 = array_get %6, %2 : i8 anchor 0
  %8 = bitcast %7 : !array<2 x i4>
  %9 = array_inject %8, %3, %4 : !array<2 x i4>
  %10 = bitcast %9 : i8
  %11 = array_inject %6, %2, %10 : !array<4 x i8>
  %12 = array_get %6, %5 : i8 anchor 1
  output "o" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "r" : i2
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = input "d" : i4
# CHECK-NEXT:   %5 = input "ra" : i2
# CHECK-NEXT:   output "o" %7
# CHECK-NEXT:   %6 = bitcast %8 : !array<4 x i8>
# CHECK-NEXT:   %7 = array_get %6, %5 : i8 anchor 1
# CHECK-NEXT:   %8 = reg "m[3][1][3:0],m[3][0][3:0],m[2][1][3:0],m[2][0][3:0],m[1][1][3:0],m[1][0][3:0],m[0][1][3:0],m[0][0][3:0]" %0, %10 en %1 : !array<8 x i4>
# CHECK-NEXT:   %9 = concat %2, %3 : i3
# CHECK-NEXT:   %10 = array_inject %8, %9, %4 : !array<8 x i4>
# CHECK-NEXT: }
