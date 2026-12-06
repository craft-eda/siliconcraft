# RUN: word(csa_merge,csa_merge)
sc.word 1
module "top" {
  %0 = input "b0" : i1
  %1 = input "b1" : i1
  %2 = input "b2" : i1
  %3 = input "t" : i2
  %4 = input "c" : i8
  %5 = zext %0 : i2
  %6 = zext %1 : i2
  %7 = zext %2 : i2
  %8 = add %5, %6 : i2
  %9 = add %8, %7 : i2
  %10 = zext %9 : i4
  %11 = zext %3 : i4
  %12 = add %10, %11 : i4
  %13 = zext %12 : i8
  %14 = add %13, %4 : i8
  output "y" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "b0" : i1
# CHECK-NEXT:   %1 = input "b1" : i1
# CHECK-NEXT:   %2 = input "b2" : i1
# CHECK-NEXT:   %3 = input "t" : i2
# CHECK-NEXT:   %4 = input "c" : i8
# CHECK-NEXT:   %5 = macc add %0 zext, add %1 zext, add %2 zext, add %3 zext, add %4 : i8
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT: }
