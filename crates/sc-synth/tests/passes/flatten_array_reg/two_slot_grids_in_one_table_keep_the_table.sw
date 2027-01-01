# RUN: word(flatten_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "r" : i2
  %2 = input "s" : i1
  %3 = input "d" : i4
  %4 = input "t" : i1
  %5 = input "e" : i2
  %6 = reg "m[3:0][7:0]" %0, %18 : !array<4 x i8>
  %7 = array_get %6, %1 : i8 anchor 0
  %8 = bitcast %7 : !array<2 x i4>
  %9 = array_inject %8, %2, %3 : !array<2 x i4>
  %10 = bitcast %9 : i8
  %11 = array_inject %6, %1, %10 : !array<4 x i8>
  %12 = array_get %11, %1 : i8 anchor 1
  %13 = bitcast %12 : !array<4 x i2>
  %14 = array_inject %13, %4, %5 : !array<4 x i2>
  %15 = bitcast %14 : i8
  %16 = array_inject %11, %1, %15 : !array<4 x i8>
  %17 = array_get %6, %1 : i8 anchor 2
  %18 = mux %2, %16, %6 : !array<4 x i8>
  output "o" %17
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "r" : i2
# CHECK-NEXT:   %2 = input "s" : i1
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "t" : i1
# CHECK-NEXT:   %5 = input "e" : i2
# CHECK-NEXT:   %6 = reg "m[3:0][7:0]" %0, %18 : !array<4 x i8>
# CHECK-NEXT:   %7 = array_get %6, %1 : i8 anchor 0
# CHECK-NEXT:   %8 = bitcast %7 : !array<2 x i4>
# CHECK-NEXT:   %9 = array_inject %8, %2, %3 : !array<2 x i4>
# CHECK-NEXT:   %10 = bitcast %9 : i8
# CHECK-NEXT:   %11 = array_inject %6, %1, %10 : !array<4 x i8>
# CHECK-NEXT:   %12 = array_get %11, %1 : i8 anchor 1
# CHECK-NEXT:   %13 = bitcast %12 : !array<4 x i2>
# CHECK-NEXT:   %14 = array_inject %13, %4, %5 : !array<4 x i2>
# CHECK-NEXT:   %15 = bitcast %14 : i8
# CHECK-NEXT:   %16 = array_inject %11, %1, %15 : !array<4 x i8>
# CHECK-NEXT:   %17 = array_get %6, %1 : i8 anchor 2
# CHECK-NEXT:   %18 = mux %2, %16, %6 : !array<4 x i8>
# CHECK-NEXT:   output "o" %17
# CHECK-NEXT: }
