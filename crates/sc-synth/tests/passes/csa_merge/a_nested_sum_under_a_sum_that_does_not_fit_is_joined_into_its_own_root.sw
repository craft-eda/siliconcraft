# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "b0" : i1
  %1 = input "b1" : i1
  %2 = input "b2" : i1
  %3 = input "t" : i2
  %4 = input "u" : i2
  %5 = input "c" : i8
  %6 = input "d" : i8
  %7 = zext %0 : i2
  %8 = zext %1 : i2
  %9 = zext %2 : i2
  %10 = add %7, %8 : i2
  %11 = add %10, %9 : i2
  %12 = zext %11 : i3
  %13 = zext %3 : i3
  %14 = zext %4 : i3
  %15 = add %12, %13 : i3
  %16 = add %15, %14 : i3
  %17 = zext %16 : i8
  %18 = add %17, %5 : i8
  %19 = add %18, %6 : i8
  output "y" %19
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "b0" : i1
# CHECK-NEXT:   %1 = input "b1" : i1
# CHECK-NEXT:   %2 = input "b2" : i1
# CHECK-NEXT:   %3 = input "t" : i2
# CHECK-NEXT:   %4 = input "u" : i2
# CHECK-NEXT:   %5 = input "c" : i8
# CHECK-NEXT:   %6 = input "d" : i8
# CHECK-NEXT:   %7 = macc add %0 zext, add %1 zext, add %2 zext, add %3 zext, add %4 zext : i3
# CHECK-NEXT:   %8 = macc add %7 zext, add %5, add %6 : i8
# CHECK-NEXT:   output "y" %8
# CHECK-NEXT: }
