# RUN: word(flatten_array_reg)
# MUTATE: flatten_array_reg.skip_range_check
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "r" : i3
  %3 = input "s" : i1
  %4 = input "d" : i4
  %5 = input "ra" : i2
  %6 = reg "m[3:0][0:1][3:0]" %0, %12 en %1 : !array<4 x i8>
  %7 = array_get %6, %2 : i8 anchor 0
  %8 = bitcast %7 : !array<2 x i4>
  %9 = array_inject %8, %3, %4 : !array<2 x i4>
  %10 = bitcast %9 : i8
  %11 = array_inject %6, %2, %10 : !array<4 x i8>
  %12 = mux %1, %11, %6 : !array<4 x i8>
  %13 = array_get %6, %5 : i8 anchor 1
  output "o" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "r" : i3
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = input "d" : i4
# CHECK-NEXT:   %5 = input "ra" : i2
# CHECK-NEXT:   %6 = reg "m[3:0][0:1][3:0]" %0, %12 en %1 : !array<4 x i8>
# CHECK-NEXT:   %7 = array_get %6, %2 : i8 anchor 0
# CHECK-NEXT:   %8 = bitcast %7 : !array<2 x i4>
# CHECK-NEXT:   %9 = array_inject %8, %3, %4 : !array<2 x i4>
# CHECK-NEXT:   %10 = bitcast %9 : i8
# CHECK-NEXT:   %11 = array_inject %6, %2, %10 : !array<4 x i8>
# CHECK-NEXT:   %12 = mux %1, %11, %6 : !array<4 x i8>
# CHECK-NEXT:   %13 = array_get %6, %5 : i8 anchor 1
# CHECK-NEXT:   output "o" %13
# CHECK-NEXT: }
