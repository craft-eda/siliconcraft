# RUN: word(lower),bit(dissolve_adders)
# MUTATE: dissolve_adders.any_operand
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = add %0, %1 : i4
  output "y" %2
}
# CHECK: sc.bit 1
# CHECK-NEXT: dp_region #0 "top.add0"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "a" 3
# CHECK-NEXT:   %5 = input "b" 0
# CHECK-NEXT:   %6 = input "b" 1
# CHECK-NEXT:   %7 = input "b" 2
# CHECK-NEXT:   %8 = input "b" 3
# CHECK-NEXT:   %9 = xor %1, %5 #0
# CHECK-NEXT:   %10 = xor %2, %6 #0
# CHECK-NEXT:   %11 = and %1, %5 #0
# CHECK-NEXT:   %12 = xor %10, %11 #0
# CHECK-NEXT:   %13 = xor %3, %7 #0
# CHECK-NEXT:   %14 = and %2, %6 #0
# CHECK-NEXT:   %15 = and %10, %11 #0
# CHECK-NEXT:   %16 = and ~%14, ~%15 #0
# CHECK-NEXT:   %17 = xor %13, %16 #0
# CHECK-NEXT:   %18 = xor %4, %8 #0
# CHECK-NEXT:   %19 = and %3, %7 #0
# CHECK-NEXT:   %20 = and %13, ~%16 #0
# CHECK-NEXT:   %21 = and ~%19, ~%20 #0
# CHECK-NEXT:   %22 = xor %18, %21 #0
# CHECK-NEXT:   output "y" 0 %9
# CHECK-NEXT:   output "y" 1 %12
# CHECK-NEXT:   output "y" 2 ~%17
# CHECK-NEXT:   output "y" 3 ~%22
# CHECK-NEXT: }
# CHECK-NEXT: // record top.add0 Add parent -
