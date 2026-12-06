# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "b0" : i1
  %1 = input "b1" : i1
  %2 = input "b2" : i1
  %3 = input "b3" : i1
  %4 = input "c" : i8
  %5 = zext %0 : i3
  %6 = zext %1 : i3
  %7 = zext %2 : i3
  %8 = zext %3 : i3
  %9 = add %5, %6 : i3
  %10 = add %9, %7 : i3
  %11 = add %10, %8 : i3
  %12 = zext %11 : i8
  %13 = add %12, %4 : i8
  output "y" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "b0" : i1
# CHECK-NEXT:   %1 = input "b1" : i1
# CHECK-NEXT:   %2 = input "b2" : i1
# CHECK-NEXT:   %3 = input "b3" : i1
# CHECK-NEXT:   %4 = input "c" : i8
# CHECK-NEXT:   %5 = macc add %0 zext, add %1 zext, add %2 zext, add %3 zext, add %4 : i8
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT: }
