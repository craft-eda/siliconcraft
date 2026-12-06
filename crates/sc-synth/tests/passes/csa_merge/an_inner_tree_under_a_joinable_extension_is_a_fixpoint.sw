# RUN: word(csa_merge,csa_merge)
sc.word 1
module "top" {
  %0 = input "p" : i4
  %1 = input "q" : i4
  %2 = input "r" : i4
  %3 = input "c" : i10
  %4 = zext %0 : i8
  %5 = zext %1 : i8
  %6 = zext %2 : i8
  %7 = add %4, %5 : i8
  %8 = add %7, %6 : i8
  %9 = zext %8 : i10
  %10 = add %9, %3 : i10
  output "y" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "p" : i4
# CHECK-NEXT:   %1 = input "q" : i4
# CHECK-NEXT:   %2 = input "r" : i4
# CHECK-NEXT:   %3 = input "c" : i10
# CHECK-NEXT:   %4 = macc add %0 zext, add %1 zext, add %2 zext, add %3 : i10
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
