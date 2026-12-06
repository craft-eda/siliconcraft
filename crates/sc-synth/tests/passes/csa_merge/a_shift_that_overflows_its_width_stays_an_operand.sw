# RUN: word(csa_merge)
# MUTATE: csa_merge.shl_interval_unscaled
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "c" : i8
  %2 = input "d" : i8
  %3 = zext %0 : i5
  %4 = const 0x2 : i5
  %5 = shl %3, %4 : i5
  %6 = zext %5 : i8
  %7 = add %6, %1 : i8
  %8 = add %7, %2 : i8
  output "y" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "c" : i8
# CHECK-NEXT:   %2 = input "d" : i8
# CHECK-NEXT:   %3 = zext %0 : i5
# CHECK-NEXT:   %4 = const 0x2 : i5
# CHECK-NEXT:   %5 = shl %3, %4 : i5
# CHECK-NEXT:   %6 = macc add %5 zext, add %1, add %2 : i8
# CHECK-NEXT:   output "y" %6
# CHECK-NEXT: }
