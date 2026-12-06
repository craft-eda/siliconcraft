# RUN: word(csa_merge)
# MUTATE: csa_merge.neg_interval_not_swapped
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "c" : i8
  %2 = input "d" : i8
  %3 = zext %0 : i4
  %4 = neg %3 : i4
  %5 = zext %4 : i8
  %6 = add %5, %1 : i8
  %7 = add %6, %2 : i8
  output "y" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "c" : i8
# CHECK-NEXT:   %2 = input "d" : i8
# CHECK-NEXT:   %3 = zext %0 : i4
# CHECK-NEXT:   %4 = neg %3 : i4
# CHECK-NEXT:   %5 = macc add %4 zext, add %1, add %2 : i8
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT: }
