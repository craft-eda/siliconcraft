# RUN: word(retype_array_reg)
# MUTATE: retype_array_reg.mux_arm_order
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "wa" : i1
  %3 = input "wd" : i4
  %4 = reg "q[7:0]" %0, %9 : i8
  %5 = bitcast %4 : !array<2 x i4>
  %6 = array_inject %5, %2, %3 : !array<2 x i4>
  %7 = bitcast %6 : i8
  %8 = const 0x0 : i8
  %9 = mux %1, %7, %8 : i8
  %10 = array_get %5, %2 : i4 anchor 0
  output "o" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "wa" : i1
# CHECK-NEXT:   %3 = input "wd" : i4
# CHECK-NEXT:   output "o" %5
# CHECK-NEXT:   %4 = array_inject %6, %2, %3 : !array<2 x i4>
# CHECK-NEXT:   %5 = array_get %6, %2 : i4 anchor 0
# CHECK-NEXT:   %6 = reg "q[3:0],q[7:4]" %0, %8 : !array<2 x i4>
# CHECK-NEXT:   %7 = const 0x0 : !array<2 x i4>
# CHECK-NEXT:   %8 = mux %1, %4, %7 : !array<2 x i4>
# CHECK-NEXT: }
