# RUN: word(retype_array_reg)
# MUTATE: retype_array_reg.keep_flat_reader
# MUTATE: retype_array_reg.wrong_name
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "we" : i1
  %3 = input "wa" : i2
  %4 = input "wd" : i4
  %5 = input "ra" : i2
  %6 = const 0x0 : i16
  %7 = reg "mem_q[15:0]" %0, %12 en %2 rst async %1, %6 : i16
  %8 = bitcast %7 : !array<4 x i4>
  %9 = array_get %8, %5 : i4 anchor 0
  %10 = array_inject %8, %3, %4 : !array<4 x i4>
  %11 = mux %2, %10, %8 : !array<4 x i4>
  %12 = bitcast %11 : i16
  output "rd" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "rst" : i1
# CHECK-NEXT:   %2 = input "we" : i1
# CHECK-NEXT:   %3 = input "wa" : i2
# CHECK-NEXT:   %4 = input "wd" : i4
# CHECK-NEXT:   %5 = input "ra" : i2
# CHECK-NEXT:   output "rd" %6
# CHECK-NEXT:   %6 = array_get %10, %5 : i4 anchor 0
# CHECK-NEXT:   %7 = array_inject %10, %3, %4 : !array<4 x i4>
# CHECK-NEXT:   %8 = mux %2, %7, %10 : !array<4 x i4>
# CHECK-NEXT:   %9 = const 0x0 : !array<4 x i4>
# CHECK-NEXT:   %10 = reg "mem_q[3:0],mem_q[7:4],mem_q[11:8],mem_q[15:12]" %0, %8 en %2 rst async %1, %9 : !array<4 x i4>
# CHECK-NEXT: }
