# RUN: word(flatten_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "r" : i2
  %2 = input "s" : i1
  %3 = input "d" : i4
  %4 = input "k" : i3
  %5 = reg "m[3:0][0:1][3:0]" %0, %11 : !array<4 x i8>
  %6 = array_get %5, %1 : i8 anchor 0
  %7 = bitcast %6 : !array<2 x i4>
  %8 = array_inject %7, %2, %3 : !array<2 x i4>
  %9 = bitcast %8 : i8
  %10 = array_inject %5, %1, %9 : !array<4 x i8>
  %11 = mux %2, %10, %5 : !array<4 x i8>
  %12 = bitcast %5 : !array<8 x i4>
  %13 = array_get %12, %4 : i4 anchor 1
  output "o" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "r" : i2
# CHECK-NEXT:   %2 = input "s" : i1
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "k" : i3
# CHECK-NEXT:   %5 = reg "m[3:0][0:1][3:0]" %0, %11 : !array<4 x i8>
# CHECK-NEXT:   %6 = array_get %5, %1 : i8 anchor 0
# CHECK-NEXT:   %7 = bitcast %6 : !array<2 x i4>
# CHECK-NEXT:   %8 = array_inject %7, %2, %3 : !array<2 x i4>
# CHECK-NEXT:   %9 = bitcast %8 : i8
# CHECK-NEXT:   %10 = array_inject %5, %1, %9 : !array<4 x i8>
# CHECK-NEXT:   %11 = mux %2, %10, %5 : !array<4 x i8>
# CHECK-NEXT:   %12 = bitcast %5 : !array<8 x i4>
# CHECK-NEXT:   %13 = array_get %12, %4 : i4 anchor 1
# CHECK-NEXT:   output "o" %13
# CHECK-NEXT: }
