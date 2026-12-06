# RUN: word(retype_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i4
  %2 = input "b" : i2
  %3 = input "c" : i2
  %4 = reg "q[7:0]" %0, %5 : i8
  %5 = concat %1, %2, %3 : i8
  %6 = bitcast %4 : !array<4 x i2>
  %7 = const 0x0 : i2
  %8 = array_get %6, %7 : i2
  output "o" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i4
# CHECK-NEXT:   %2 = input "b" : i2
# CHECK-NEXT:   %3 = input "c" : i2
# CHECK-NEXT:   %4 = reg "q[7:0]" %0, %5 : i8
# CHECK-NEXT:   %5 = concat %1, %2, %3 : i8
# CHECK-NEXT:   %6 = bitcast %4 : !array<4 x i2>
# CHECK-NEXT:   %7 = const 0x0 : i2
# CHECK-NEXT:   %8 = array_get %6, %7 : i2
# CHECK-NEXT:   output "o" %8
# CHECK-NEXT: }
