# RUN: word(lower),bit(legalize_dff{flops=["plain"]})
# MUTATE: legalize_dff.reset_under_hold
# MUTATE: legalize_dff.gated_hold_dropped
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "en" : i1
  %3 = input "d" : i2
  %4 = const 0x2 : i2
  %5 = reg "qc[1:0]" %0, %3 en %2 rst sync %1, %4 : i2
  %6 = reg "qe[1:0]" %0, %3 en %2 rst sync_en %1, %4 : i2
  output "qc" %5
  output "qe" %6
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "clk" 0
# CHECK-NEXT:   %2 = input "rst" 0
# CHECK-NEXT:   %3 = input "en" 0
# CHECK-NEXT:   %4 = input "d" 0
# CHECK-NEXT:   %5 = input "d" 1
# CHECK-NEXT:   %6 = dff "qc[0]" clk %1 d %14
# CHECK-NEXT:   %7 = dff "qc[1]" clk %1 d ~%19
# CHECK-NEXT:   %8 = and %2, %3
# CHECK-NEXT:   %9 = dff "qe[0]" clk %1 d ~%23
# CHECK-NEXT:   %10 = dff "qe[1]" clk %1 d ~%28
# CHECK-NEXT:   %11 = and %3, %4
# CHECK-NEXT:   %12 = and ~%3, %6
# CHECK-NEXT:   %13 = and ~%11, ~%12
# CHECK-NEXT:   %14 = and ~%2, ~%13
# CHECK-NEXT:   %15 = and %3, %5
# CHECK-NEXT:   %16 = and ~%3, %7
# CHECK-NEXT:   %17 = and ~%15, ~%16
# CHECK-NEXT:   %18 = and ~%2, ~%17
# CHECK-NEXT:   %19 = and ~%2, ~%18
# CHECK-NEXT:   %20 = and ~%2, %4
# CHECK-NEXT:   %21 = and %3, %20
# CHECK-NEXT:   %22 = and ~%3, %9
# CHECK-NEXT:   %23 = and ~%21, ~%22
# CHECK-NEXT:   %24 = and ~%2, %5
# CHECK-NEXT:   %25 = and ~%2, ~%24
# CHECK-NEXT:   %26 = and %3, ~%25
# CHECK-NEXT:   %27 = and ~%3, %10
# CHECK-NEXT:   %28 = and ~%26, ~%27
# CHECK-NEXT:   output "qc" 0 %6
# CHECK-NEXT:   output "qc" 1 %7
# CHECK-NEXT:   output "qe" 0 %9
# CHECK-NEXT:   output "qe" 1 %10
# CHECK-NEXT: }
