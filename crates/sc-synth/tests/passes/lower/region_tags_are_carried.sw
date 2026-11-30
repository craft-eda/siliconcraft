# RUN: word(lower)
sc.word 1
dp_region #0 "and"
dp_region #1 "mux"
dp_region #2 "reg"
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "a" : i3
  %3 = input "b" : i3
  %4 = and %2, %3 : i3 #0
  %5 = mux %1, %2, %4 : i3 #1
  %6 = reg "q[2:0]" %0, %5 en %1 : i3 #2
  %7 = xor %2, %3 : i3
  output "q" %6
  output "p" %7
}
# CHECK: sc.bit 1
# CHECK-NEXT: dp_region #0 "and"
# CHECK-NEXT: dp_region #1 "mux"
# CHECK-NEXT: dp_region #2 "reg"
# CHECK-NEXT: module "top" {
# CHECK:   %9 = and %3, %6 #0
# CHECK-NEXT:   %10 = and %4, %7 #0
# CHECK-NEXT:   %11 = and %5, %8 #0
# CHECK-NEXT:   %12 = and %2, %3 #1
# CHECK-NEXT:   %13 = and ~%2, %9 #1
# CHECK-NEXT:   %14 = and ~%12, ~%13 #1
# CHECK-NEXT:   %15 = and %2, %4 #1
# CHECK-NEXT:   %16 = and ~%2, %10 #1
# CHECK-NEXT:   %17 = and ~%15, ~%16 #1
# CHECK-NEXT:   %18 = and %2, %5 #1
# CHECK-NEXT:   %19 = and ~%2, %11 #1
# CHECK-NEXT:   %20 = and ~%18, ~%19 #1
# CHECK-NEXT:   %21 = dff "q[0]" clk %1 d ~%14 en %2 #2
# CHECK-NEXT:   %22 = dff "q[1]" clk %1 d ~%17 en %2 #2
# CHECK-NEXT:   %23 = dff "q[2]" clk %1 d ~%20 en %2 #2
# CHECK-NEXT:   %24 = xor %3, %6
# CHECK-NEXT:   %25 = xor %4, %7
# CHECK-NEXT:   %26 = xor %5, %8
# CHECK: }
