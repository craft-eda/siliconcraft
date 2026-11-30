# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "s0" : i1
  %1 = input "s1" : i1
  %2 = input "s2" : i1
  %3 = input "d0" : i1
  %4 = input "d1" : i1
  %5 = input "d2" : i1
  %6 = input "d3" : i1
  %7 = mux %2, %5, %6 : i1
  %8 = mux %1, %4, %7 : i1
  %9 = mux %0, %3, %8 : i1
  output "y" %9
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %8 = and %3, %6
# CHECK-NEXT:   %9 = and ~%3, %7
# CHECK-NEXT:   %10 = and ~%8, ~%9
# CHECK-NEXT:   %11 = and %2, %5
# CHECK-NEXT:   %12 = and ~%2, ~%10
# CHECK-NEXT:   %13 = and ~%11, ~%12
# CHECK-NEXT:   %14 = and %1, %4
# CHECK-NEXT:   %15 = and ~%1, ~%13
# CHECK-NEXT:   %16 = and ~%14, ~%15
# CHECK-NEXT:   output "y" 0 ~%16
# CHECK-NEXT: }
