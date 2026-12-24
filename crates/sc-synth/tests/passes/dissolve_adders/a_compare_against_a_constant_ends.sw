# RUN: word(lower),bit(dissolve_adders)
# MUTATE: dissolve_adders.keep_adders
sc.word 1
module "top" {
  %0 = input "a" : i6
  %1 = const 0x15 : i6
  %2 = icmp ult %0, %1 : i1
  output "y" %2
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "a" 3
# CHECK-NEXT:   %5 = input "a" 4
# CHECK-NEXT:   %6 = input "a" 5
# CHECK-NEXT:   %7 = and %4, %5
# CHECK-NEXT:   %8 = and ~%4, %5
# CHECK-NEXT:   %9 = and %2, %3
# CHECK-NEXT:   %10 = and ~%2, %3
# CHECK-NEXT:   %11 = and %1, %10
# CHECK-NEXT:   %12 = and ~%9, ~%11
# CHECK-NEXT:   %13 = and %8, ~%12
# CHECK-NEXT:   %14 = and ~%7, ~%13
# CHECK-NEXT:   %15 = and ~%6, ~%14
# CHECK-NEXT:   %16 = and ~%6, ~%15
# CHECK-NEXT:   output "y" 0 %16
# CHECK-NEXT: }
