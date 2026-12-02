# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "x" : i2
  %1 = input "d0" : i1
  %2 = input "d1" : i1
  %3 = input "d2" : i1
  %4 = input "d3" : i1
  %5 = const 0x0 : i2
  %6 = const 0x1 : i2
  %7 = const 0x2 : i2
  %8 = const 0x3 : i2
  %9 = icmp eq %0, %5 : i1
  %10 = icmp eq %0, %6 : i1
  %11 = icmp eq %0, %7 : i1
  %12 = icmp eq %0, %8 : i1
  %13 = concat %12, %11, %10, %9 : i4
  %14 = onehot_mux %13, %1, %2, %3, %4 : i1
  output "y" %14
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "x" 0
# CHECK-NEXT:   %2 = input "x" 1
# CHECK-NEXT:   %3 = input "d0" 0
# CHECK-NEXT:   %4 = input "d1" 0
# CHECK-NEXT:   %5 = input "d2" 0
# CHECK-NEXT:   %6 = input "d3" 0
# CHECK-NEXT:   %7 = and ~%1, ~%2
# CHECK-NEXT:   %8 = and %1, ~%2
# CHECK-NEXT:   %9 = and ~%1, %2
# CHECK-NEXT:   %10 = and %1, %2
# CHECK-NEXT:   %11 = and %3, %7
# CHECK-NEXT:   %12 = and %4, %8
# CHECK-NEXT:   %13 = and %5, %9
# CHECK-NEXT:   %14 = and %6, %10
# CHECK-NEXT:   %15 = and ~%11, ~%12
# CHECK-NEXT:   %16 = and ~%13, ~%14
# CHECK-NEXT:   %17 = and %15, %16
# CHECK-NEXT:   output "y" 0 ~%17
# CHECK-NEXT: }
