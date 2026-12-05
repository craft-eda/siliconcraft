# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i6
  %1 = input "b" : i6
  %2 = input "n" : i3
  %3 = zext %2 : i6
  %4 = add %0, %3 : i6
  %5 = add %4, %1 : i6
  output "y" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i6
# CHECK-NEXT:   %1 = input "b" : i6
# CHECK-NEXT:   %2 = input "n" : i3
# CHECK-NEXT:   %3 = macc add %0, add %2 zext, add %1 : i6
# CHECK-NEXT:   output "y" %3
# CHECK-NEXT: }
