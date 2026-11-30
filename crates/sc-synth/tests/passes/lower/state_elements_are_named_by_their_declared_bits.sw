# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "en" : i1
  %2 = input "d" : i4
  %3 = input "d2" : i2
  %4 = input "d1" : i1
  %5 = reg "q[7:4]" %0, %2 : i4
  %6 = reg "mem[3][1:0]" %0, %3 : i2
  %7 = reg "flag" %0, %4 : i1
  %8 = latch "lat[0:1]" %1, %3 : i2
  %9 = clock_gate "gate" %0, %1, %4 : i1
  output "r" %5
  output "r2" %6
  output "r1" %7
  output "l" %8
  output "g" %9
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %10 = dff "q[4]" clk %1 d %3
# CHECK-NEXT:   %11 = dff "q[5]" clk %1 d %4
# CHECK-NEXT:   %12 = dff "q[6]" clk %1 d %5
# CHECK-NEXT:   %13 = dff "q[7]" clk %1 d %6
# CHECK-NEXT:   %14 = dff "mem[3][0]" clk %1 d %7
# CHECK-NEXT:   %15 = dff "mem[3][1]" clk %1 d %8
# CHECK-NEXT:   %16 = dff "flag" clk %1 d %9
# CHECK-NEXT:   %17 = latch "lat[1]" en %2 d %7
# CHECK-NEXT:   %18 = latch "lat[0]" en %2 d %8
# CHECK-NEXT:   %19 = clock_gate "gate" clk %1 en %2 te %9
# CHECK: }
