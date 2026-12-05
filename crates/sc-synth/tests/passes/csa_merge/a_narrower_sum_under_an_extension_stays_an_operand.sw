# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i6
  %1 = input "p" : i3
  %2 = input "q" : i3
  %3 = input "r" : i3
  %4 = add %1, %2 : i3
  %5 = add %4, %3 : i3
  %6 = zext %5 : i6
  %7 = add %0, %6 : i6
  %8 = add %7, %0 : i6
  output "y" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i6
# CHECK-NEXT:   %1 = input "p" : i3
# CHECK-NEXT:   %2 = input "q" : i3
# CHECK-NEXT:   %3 = input "r" : i3
# CHECK-NEXT:   %4 = macc add %1, add %2, add %3 : i3
# CHECK-NEXT:   %5 = macc add %0, add %4 zext, add %0 : i6
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT: }
