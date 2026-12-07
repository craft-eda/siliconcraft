# RUN: word(lower),bit(legalize_dff{flops=["plain", "enable", "sync_reset"]})
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "en" : i1
  %3 = input "d" : i2
  %4 = input "v" : i2
  %5 = reg "qv[1:0]" %0, %3 en %2 rst sync %1, %4 : i2
  output "qv" %5
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "clk" 0
# CHECK-NEXT:   %2 = input "rst" 0
# CHECK-NEXT:   %3 = input "en" 0
# CHECK-NEXT:   %4 = input "d" 0
# CHECK-NEXT:   %5 = input "d" 1
# CHECK-NEXT:   %6 = input "v" 0
# CHECK-NEXT:   %7 = input "v" 1
# CHECK-NEXT:   %8 = and ~%2, ~%3
# CHECK-NEXT:   %9 = dff "qv[0]" clk %1 d ~%13 en ~%8
# CHECK-NEXT:   %10 = dff "qv[1]" clk %1 d ~%16 en ~%8
# CHECK-NEXT:   %11 = and %2, %6
# CHECK-NEXT:   %12 = and ~%2, %4
# CHECK-NEXT:   %13 = and ~%11, ~%12
# CHECK-NEXT:   %14 = and %2, %7
# CHECK-NEXT:   %15 = and ~%2, %5
# CHECK-NEXT:   %16 = and ~%14, ~%15
# CHECK-NEXT:   output "qv" 0 %9
# CHECK-NEXT:   output "qv" 1 %10
# CHECK-NEXT: }
