# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "en" : i1
  %3 = input "d" : i4
  %4 = const 0x5 : i4
  %5 = reg "q[3:0]" %0, %3 en %2 rst async %1, %4 : i4
  output "q" %5
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %8 = dff "q[0]" clk %1 d ~%14 async set %2
# CHECK-NEXT:   %9 = dff "q[1]" clk %1 d ~%17 async reset %2
# CHECK-NEXT:   %10 = dff "q[2]" clk %1 d ~%20 async set %2
# CHECK-NEXT:   %11 = dff "q[3]" clk %1 d ~%23 async reset %2
# CHECK-NEXT:   %12 = and %3, %4
# CHECK-NEXT:   %13 = and ~%3, %8
# CHECK-NEXT:   %14 = and ~%12, ~%13
# CHECK-NEXT:   %15 = and %3, %5
# CHECK-NEXT:   %16 = and ~%3, %9
# CHECK-NEXT:   %17 = and ~%15, ~%16
# CHECK-NEXT:   %18 = and %3, %6
# CHECK-NEXT:   %19 = and ~%3, %10
# CHECK-NEXT:   %20 = and ~%18, ~%19
# CHECK-NEXT:   %21 = and %3, %7
# CHECK-NEXT:   %22 = and ~%3, %11
# CHECK-NEXT:   %23 = and ~%21, ~%22
# CHECK-NEXT:   output "q" 0 %8
# CHECK-NEXT:   output "q" 1 %9
# CHECK-NEXT:   output "q" 2 %10
# CHECK-NEXT:   output "q" 3 %11
# CHECK-NEXT: }
