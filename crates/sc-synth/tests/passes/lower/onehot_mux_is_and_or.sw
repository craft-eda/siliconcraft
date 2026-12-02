# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "sel" : i4
  %1 = input "d0" : i2
  %2 = input "d1" : i2
  %3 = input "d2" : i2
  %4 = input "d3" : i2
  %5 = onehot_mux %0, %1, %2, %3, %4 : i2
  output "y" %5
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "sel" 0
# CHECK-NEXT:   %2 = input "sel" 1
# CHECK-NEXT:   %3 = input "sel" 2
# CHECK-NEXT:   %4 = input "sel" 3
# CHECK-NEXT:   %5 = input "d0" 0
# CHECK-NEXT:   %6 = input "d0" 1
# CHECK-NEXT:   %7 = input "d1" 0
# CHECK-NEXT:   %8 = input "d1" 1
# CHECK-NEXT:   %9 = input "d2" 0
# CHECK-NEXT:   %10 = input "d2" 1
# CHECK-NEXT:   %11 = input "d3" 0
# CHECK-NEXT:   %12 = input "d3" 1
# CHECK-NEXT:   %13 = and %1, %5
# CHECK-NEXT:   %14 = and %2, %7
# CHECK-NEXT:   %15 = and %3, %9
# CHECK-NEXT:   %16 = and %4, %11
# CHECK-NEXT:   %17 = and ~%13, ~%14
# CHECK-NEXT:   %18 = and ~%15, ~%16
# CHECK-NEXT:   %19 = and %17, %18
# CHECK-NEXT:   %20 = and %1, %6
# CHECK-NEXT:   %21 = and %2, %8
# CHECK-NEXT:   %22 = and %3, %10
# CHECK-NEXT:   %23 = and %4, %12
# CHECK-NEXT:   %24 = and ~%20, ~%21
# CHECK-NEXT:   %25 = and ~%22, ~%23
# CHECK-NEXT:   %26 = and %24, %25
# CHECK-NEXT:   output "y" 0 ~%19
# CHECK-NEXT:   output "y" 1 ~%26
# CHECK-NEXT: }
