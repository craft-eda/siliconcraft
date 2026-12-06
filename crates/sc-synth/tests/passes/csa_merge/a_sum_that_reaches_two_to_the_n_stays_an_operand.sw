# RUN: word(csa_merge)
# MUTATE: csa_merge.bound_off_by_one
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i8
  %3 = input "d" : i8
  %4 = zext %0 : i4
  %5 = zext %1 : i4
  %6 = const 0x2 : i4
  %7 = add %4, %5 : i4
  %8 = add %7, %6 : i4
  %9 = zext %8 : i8
  %10 = add %9, %2 : i8
  %11 = add %10, %3 : i8
  output "y" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i8
# CHECK-NEXT:   %3 = input "d" : i8
# CHECK-NEXT:   %4 = const 0x2 : i4
# CHECK-NEXT:   %5 = macc add %0 zext, add %1 zext, add %4 : i4
# CHECK-NEXT:   %6 = macc add %5 zext, add %2, add %3 : i8
# CHECK-NEXT:   output "y" %6
# CHECK-NEXT: }
