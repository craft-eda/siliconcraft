# RUN: word(flatten_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "r" : i1
  %2 = input "s" : i1
  %3 = input "d" : i4
  %4 = reg "m[2:0][0:1][3:0]" %0, %9 : !array<3 x i8>
  %5 = array_get %4, %1 : i8 anchor 0
  %6 = bitcast %5 : !array<2 x i4>
  %7 = array_inject %6, %2, %3 : !array<2 x i4>
  %8 = bitcast %7 : i8
  %9 = array_inject %4, %1, %8 : !array<3 x i8>
  %10 = array_get %4, %1 : i8 anchor 1
  output "o" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "r" : i1
# CHECK-NEXT:   %2 = input "s" : i1
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = reg "m[2:0][0:1][3:0]" %0, %9 : !array<3 x i8>
# CHECK-NEXT:   %5 = array_get %4, %1 : i8 anchor 0
# CHECK-NEXT:   %6 = bitcast %5 : !array<2 x i4>
# CHECK-NEXT:   %7 = array_inject %6, %2, %3 : !array<2 x i4>
# CHECK-NEXT:   %8 = bitcast %7 : i8
# CHECK-NEXT:   %9 = array_inject %4, %1, %8 : !array<3 x i8>
# CHECK-NEXT:   %10 = array_get %4, %1 : i8 anchor 1
# CHECK-NEXT:   output "o" %10
# CHECK-NEXT: }
