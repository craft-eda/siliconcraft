# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i2
  %2 = reg "q[1:0]" %0, %1 keep : i2
  %3 = reg "p[1:0]" %0, %1 : i2
  %4 = latch "l[1:0]" %0, %1 keep : i2
  output "y" %2
  output "z" %3
  output "w" %4
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "clk" 0
# CHECK-NEXT:   %2 = input "d" 0
# CHECK-NEXT:   %3 = input "d" 1
# CHECK-NEXT:   %4 = dff "q[0]" clk %1 d %2 keep
# CHECK-NEXT:   %5 = dff "q[1]" clk %1 d %3 keep
# CHECK-NEXT:   %6 = dff "p[0]" clk %1 d %2
# CHECK-NEXT:   %7 = dff "p[1]" clk %1 d %3
# CHECK-NEXT:   %8 = latch "l[0]" en %1 d %2 keep
# CHECK-NEXT:   %9 = latch "l[1]" en %1 d %3 keep
# CHECK-NEXT:   output "y" 0 %4
# CHECK-NEXT:   output "y" 1 %5
# CHECK-NEXT:   output "z" 0 %6
# CHECK-NEXT:   output "z" 1 %7
# CHECK-NEXT:   output "w" 0 %8
# CHECK-NEXT:   output "w" 1 %9
# CHECK-NEXT: }
