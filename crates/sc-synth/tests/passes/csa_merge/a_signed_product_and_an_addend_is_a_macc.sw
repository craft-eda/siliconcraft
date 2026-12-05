# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i6
  %3 = sext %0 : i6
  %4 = sext %1 : i6
  %5 = mul %3, %4 : i6
  %6 = sub %2, %5 : i6
  output "y" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i6
# CHECK-NEXT:   %3 = sext %0 : i6
# CHECK-NEXT:   %4 = sext %1 : i6
# CHECK-NEXT:   %5 = macc add %2, sub %3 mul %4 : i6
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT: }
