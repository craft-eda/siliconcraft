# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = xor %0, %1 : i4
  %3 = or_r %2 : i1
  %4 = xor %0, %1 : i4
  %5 = or_r %4 : i1
  %6 = xor %0, %1 : i4
  %7 = or_r %6 : i1
  output "o0" %3
  output "o1" %5
  output "o2" %7
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %9 = xor %1, %5
# CHECK-NEXT:   %10 = xor %2, %6
# CHECK-NEXT:   %11 = xor %3, %7
# CHECK-NEXT:   %12 = xor %4, %8
# CHECK-NEXT:   %13 = and ~%9, ~%10
# CHECK-NEXT:   %14 = and ~%11, ~%12
# CHECK-NEXT:   %15 = and %13, %14
# CHECK-NEXT:   output "o0" 0 ~%15
# CHECK-NEXT:   output "o1" 0 ~%15
# CHECK-NEXT:   output "o2" 0 ~%15
# CHECK-NEXT: }
