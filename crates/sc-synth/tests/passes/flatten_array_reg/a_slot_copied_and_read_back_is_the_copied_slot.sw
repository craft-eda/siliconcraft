# RUN: word(flatten_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "r" : i2
  %3 = input "s" : i1
  %4 = input "ra" : i2
  %5 = input "sa" : i1
  %6 = reg "m[3:0][0:1][3:0]" %0, %21 en %1 : !array<4 x i8>
  %7 = array_get %6, %4 : i8 anchor 0
  %8 = bitcast %7 : !array<2 x i4>
  %9 = array_get %8, %5 : i4 anchor 1
  %10 = array_get %6, %2 : i8 anchor 2
  %11 = bitcast %10 : !array<2 x i4>
  %12 = array_inject %11, %3, %9 : !array<2 x i4>
  %13 = bitcast %12 : i8
  %14 = array_inject %6, %2, %13 : !array<4 x i8>
  %15 = array_get %14, %2 : i8 anchor 3
  %16 = bitcast %15 : !array<2 x i4>
  %17 = array_get %16, %3 : i4 anchor 4
  %18 = not %17 : i4
  %19 = array_inject %16, %3, %18 : !array<2 x i4>
  %20 = bitcast %19 : i8
  %21 = array_inject %14, %2, %20 : !array<4 x i8>
  output "o" %17
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "r" : i2
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = input "ra" : i2
# CHECK-NEXT:   %5 = input "sa" : i1
# CHECK-NEXT:   output "o" %7
# CHECK-NEXT:   %6 = concat %4, %5 : i3
# CHECK-NEXT:   %7 = array_get %9, %6 : i4 anchor 1
# CHECK-NEXT:   %8 = not %7 : i4
# CHECK-NEXT:   %9 = reg "m[3][1][3:0],m[3][0][3:0],m[2][1][3:0],m[2][0][3:0],m[1][1][3:0],m[1][0][3:0],m[0][1][3:0],m[0][0][3:0]" %0, %12 en %1 : !array<8 x i4>
# CHECK-NEXT:   %10 = concat %2, %3 : i3
# CHECK-NEXT:   %11 = array_inject %9, %10, %7 : !array<8 x i4>
# CHECK-NEXT:   %12 = array_inject %11, %10, %8 : !array<8 x i4>
# CHECK-NEXT: }
