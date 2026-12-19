# RUN: word(predecode, lower)
sc.word 1
module "top" {
  %0 = input "x" : i8
  %1 = const 0x12 : i8
  %2 = icmp eq %0, %1 : i1
  %3 = const 0x13 : i8
  %4 = icmp eq %0, %3 : i1
  %5 = const 0x22 : i8
  %6 = icmp eq %0, %5 : i1
  output "o0" %2
  output "o1" %4
  output "o2" %6
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "x" 0
# CHECK-NEXT:   %2 = input "x" 1
# CHECK-NEXT:   %3 = input "x" 2
# CHECK-NEXT:   %4 = input "x" 3
# CHECK-NEXT:   %5 = input "x" 4
# CHECK-NEXT:   %6 = input "x" 5
# CHECK-NEXT:   %7 = input "x" 6
# CHECK-NEXT:   %8 = input "x" 7
# CHECK-NEXT:   %9 = and %2, ~%3
# CHECK-NEXT:   %10 = and ~%4, %9
# CHECK-NEXT:   %11 = and %5, ~%6
# CHECK-NEXT:   %12 = and ~%7, ~%8
# CHECK-NEXT:   %13 = and %11, %12
# CHECK-NEXT:   %14 = and ~%1, %10
# CHECK-NEXT:   %15 = and %13, %14
# CHECK-NEXT:   %16 = and %1, %10
# CHECK-NEXT:   %17 = and %13, %16
# CHECK-NEXT:   %18 = and ~%5, %6
# CHECK-NEXT:   %19 = and %12, %18
# CHECK-NEXT:   %20 = and %14, %19
# CHECK-NEXT:   output "o0" 0 %15
# CHECK-NEXT:   output "o1" 0 %17
# CHECK-NEXT:   output "o2" 0 %20
# CHECK-NEXT: }
