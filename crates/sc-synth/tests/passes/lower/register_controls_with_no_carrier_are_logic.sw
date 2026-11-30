# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "d" : i2
  %3 = const 0x2 : i2
  %4 = reg "qc[1:0]" %0, %2 rst sync %1, %3 : i2
  output "qc" %4
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %5 = dff "qc[0]" clk %1 d %7
# CHECK-NEXT:   %6 = dff "qc[1]" clk %1 d ~%9
# CHECK-NEXT:   %7 = and ~%2, %3
# CHECK-NEXT:   %8 = and ~%2, %4
# CHECK-NEXT:   %9 = and ~%2, ~%8
# CHECK-NEXT:   output "qc" 0 %5
# CHECK-NEXT:   output "qc" 1 %6
# CHECK-NEXT: }
