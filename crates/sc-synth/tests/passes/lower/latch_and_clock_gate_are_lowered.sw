# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "en" : i1
  %2 = input "te" : i1
  %3 = input "d" : i2
  %4 = latch "l[1:0]" %1, %3 : i2
  %5 = clock_gate "cg" %0, %1, %2 : i1
  output "l" %4
  output "g" %5
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %6 = latch "l[0]" en %2 d %4
# CHECK-NEXT:   %7 = latch "l[1]" en %2 d %5
# CHECK-NEXT:   %8 = clock_gate "cg" clk %1 en %2 te %3
# CHECK-NEXT:   output "l" 0 %6
# CHECK-NEXT:   output "l" 1 %7
# CHECK-NEXT:   output "g" 0 %8
# CHECK-NEXT: }
