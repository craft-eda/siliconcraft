# RUN: word(flatten_array_reg)
# MUTATE: flatten_array_reg.skip_free_check
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "r" : i1
  %2 = input "c" : i1
  %3 = input "s" : i1
  %4 = input "d" : i1
  %5 = undef : i1
  %6 = mux %2, %3, %5 : i1
  %7 = reg "m[1:0][0:1]" %0, %12 : !array<2 x i2>
  %8 = array_get %7, %1 : i2 anchor 0
  %9 = bitcast %8 : !array<2 x i1>
  %10 = array_inject %9, %6, %4 : !array<2 x i1>
  %11 = bitcast %10 : i2
  %12 = array_inject %7, %1, %11 : !array<2 x i2>
  output "o" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "r" : i1
# CHECK-NEXT:   %2 = input "c" : i1
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = input "d" : i1
# CHECK-NEXT:   %5 = undef : i1
# CHECK-NEXT:   %6 = mux %2, %3, %5 : i1
# CHECK-NEXT:   %7 = reg "m[1:0][0:1]" %0, %12 : !array<2 x i2>
# CHECK-NEXT:   %8 = array_get %7, %1 : i2 anchor 0
# CHECK-NEXT:   %9 = bitcast %8 : !array<2 x i1>
# CHECK-NEXT:   %10 = array_inject %9, %6, %4 : !array<2 x i1>
# CHECK-NEXT:   %11 = bitcast %10 : i2
# CHECK-NEXT:   %12 = array_inject %7, %1, %11 : !array<2 x i2>
# CHECK-NEXT:   output "o" %8
# CHECK-NEXT: }
