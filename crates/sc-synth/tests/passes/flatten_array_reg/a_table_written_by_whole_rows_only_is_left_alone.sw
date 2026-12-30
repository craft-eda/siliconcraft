# RUN: word(flatten_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "r" : i2
  %3 = input "d" : i8
  %4 = input "ra" : i2
  %5 = reg "m[3:0][7:0]" %0, %9 en %1 : !array<4 x i8>
  %6 = array_get %5, %4 : i8 anchor 0
  %7 = bitcast %6 : !array<2 x i4>
  %8 = array_inject %5, %2, %3 : !array<4 x i8>
  %9 = mux %1, %8, %5 : !array<4 x i8>
  %10 = const 0x0 : i1
  %11 = array_get %7, %10 : i4 anchor 1
  output "o" %6
  output "p" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "r" : i2
# CHECK-NEXT:   %3 = input "d" : i8
# CHECK-NEXT:   %4 = input "ra" : i2
# CHECK-NEXT:   %5 = reg "m[3:0][7:0]" %0, %9 en %1 : !array<4 x i8>
# CHECK-NEXT:   %6 = array_get %5, %4 : i8 anchor 0
# CHECK-NEXT:   %7 = bitcast %6 : !array<2 x i4>
# CHECK-NEXT:   %8 = array_inject %5, %2, %3 : !array<4 x i8>
# CHECK-NEXT:   %9 = mux %1, %8, %5 : !array<4 x i8>
# CHECK-NEXT:   %10 = const 0x0 : i1
# CHECK-NEXT:   %11 = array_get %7, %10 : i4 anchor 1
# CHECK-NEXT:   output "o" %6
# CHECK-NEXT:   output "p" %11
# CHECK-NEXT: }
