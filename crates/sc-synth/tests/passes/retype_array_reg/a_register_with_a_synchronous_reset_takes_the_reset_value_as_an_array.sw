# RUN: word(retype_array_reg)
# MUTATE: retype_array_reg.reset_value
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "wa" : i1
  %3 = input "wd" : i4
  %4 = const 0x9 : i8
  %5 = reg "q[7:0]" %0, %9 rst sync %1, %4 : i8
  %6 = bitcast %5 : !array<2 x i4>
  %7 = array_inject %6, %2, %3 : !array<2 x i4>
  %8 = array_get %6, %2 : i4 anchor 0
  %9 = bitcast %7 : i8
  output "rd" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "rst" : i1
# CHECK-NEXT:   %2 = input "wa" : i1
# CHECK-NEXT:   %3 = input "wd" : i4
# CHECK-NEXT:   output "rd" %5
# CHECK-NEXT:   %4 = array_inject %7, %2, %3 : !array<2 x i4>
# CHECK-NEXT:   %5 = array_get %7, %2 : i4 anchor 0
# CHECK-NEXT:   %6 = const 0x9 : !array<2 x i4>
# CHECK-NEXT:   %7 = reg "q[3:0],q[7:4]" %0, %4 rst sync %1, %6 : !array<2 x i4>
# CHECK-NEXT: }
