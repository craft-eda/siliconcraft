# RUN: word(retype_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "i" : i2
  %3 = reg "q[7:0]" %0, %4 : i8
  %4 = bitcast %5 : i8
  %5 = array_inject %6, %2, %1 : !array<4 x i2>
  %6 = bitcast %3 : !array<4 x i2>
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "i" : i2
# CHECK-NEXT:   %3 = reg "q[7:0]" %0, %4 : i8
# CHECK-NEXT:   %4 = bitcast %5 : i8
# CHECK-NEXT:   %5 = array_inject %6, %2, %1 : !array<4 x i2>
# CHECK-NEXT:   %6 = bitcast %3 : !array<4 x i2>
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT: }
