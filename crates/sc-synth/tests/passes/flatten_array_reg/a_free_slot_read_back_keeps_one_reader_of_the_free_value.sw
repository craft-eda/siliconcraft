# RUN: word(flatten_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "r" : i1
  %3 = input "s" : i1
  %4 = undef : i2
  %5 = input "ra" : i1
  %6 = reg "m[1:0][0:1][1:0]" %0, %12 en %1 : !array<2 x i4>
  %7 = array_get %6, %2 : i4 anchor 0
  %8 = bitcast %7 : !array<2 x i2>
  %9 = array_inject %8, %3, %4 : !array<2 x i2>
  %10 = bitcast %9 : i4
  %11 = array_inject %6, %2, %10 : !array<2 x i4>
  %12 = mux %1, %11, %6 : !array<2 x i4>
  %13 = array_get %11, %2 : i4 anchor 1
  %14 = bitcast %13 : !array<2 x i2>
  %15 = array_get %14, %3 : i2 anchor 2
  %16 = array_get %6, %5 : i4 anchor 3
  output "o" %15
  output "p" %16
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "r" : i1
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = input "ra" : i1
# CHECK-NEXT:   output "o" %12
# CHECK-NEXT:   output "p" %7
# CHECK-NEXT:   %5 = undef : i2
# CHECK-NEXT:   %6 = bitcast %8 : !array<2 x i4>
# CHECK-NEXT:   %7 = array_get %6, %4 : i4 anchor 3
# CHECK-NEXT:   %8 = reg "m[1][1][1:0],m[1][0][1:0],m[0][1][1:0],m[0][0][1:0]" %0, %11 en %1 : !array<4 x i2>
# CHECK-NEXT:   %9 = concat %2, %3 : i2
# CHECK-NEXT:   %10 = array_inject %8, %9, %5 : !array<4 x i2>
# CHECK-NEXT:   %11 = mux %1, %10, %8 : !array<4 x i2>
# CHECK-NEXT:   %12 = array_get %10, %9 : i2 anchor 2
# CHECK-NEXT: }
