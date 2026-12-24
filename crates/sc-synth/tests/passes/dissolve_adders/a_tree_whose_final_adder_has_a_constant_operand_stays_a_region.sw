# RUN: word(lower),bit(dissolve_adders)
# MUTATE: dissolve_adders.every_kind
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x5 : i8
  %3 = macc add %0 zext, add %1 zext shl 4, add %2 : i8
  output "y" %3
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
# CHECK-NEXT:   %9 = xor %1, %2 #0
# CHECK-NEXT:   %10 = and %1, %2 #0
# CHECK-NEXT:   %11 = xor %3, %10 #0
# CHECK-NEXT:   %12 = and ~%3, %10 #0
# CHECK-NEXT:   %13 = and ~%3, ~%12 #0
# CHECK-NEXT:   %14 = xor %4, %13 #0
# CHECK-NEXT:   %15 = and %3, %4 #0
# CHECK-NEXT:   %16 = and ~%3, %4 #0
# CHECK-NEXT:   %17 = and %10, %16 #0
# CHECK-NEXT:   %18 = and ~%15, ~%17 #0
# CHECK-NEXT:   %19 = xor %5, %18 #0
# CHECK-NEXT:   %20 = and %5, ~%18 #0
# CHECK-NEXT:   %21 = xor %6, %20 #0
# CHECK-NEXT:   %22 = and %5, %6 #0
# CHECK-NEXT:   %23 = and ~%18, %22 #0
# CHECK-NEXT:   %24 = xor %7, %23 #0
# CHECK-NEXT:   %25 = and %7, %23 #0
# CHECK-NEXT:   %26 = xor %8, %25 #0
# CHECK-NEXT:   output "y" 0 ~%1
# CHECK-NEXT:   output "y" 1 %9
# CHECK-NEXT:   output "y" 2 ~%11
# CHECK-NEXT:   output "y" 3 ~%14
# CHECK-NEXT:   output "y" 4 ~%19
# CHECK-NEXT:   output "y" 5 %21
# CHECK-NEXT:   output "y" 6 %24
# CHECK-NEXT:   output "y" 7 %26
# CHECK-NEXT: }
# CHECK-NEXT: // record top.sum0 Sum parent -
# CHECK-NEXT: // record top.add0 Add parent top.sum0
