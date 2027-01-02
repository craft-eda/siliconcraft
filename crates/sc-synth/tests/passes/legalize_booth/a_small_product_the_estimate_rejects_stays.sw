# RUN: word(legalize_booth{rows=true, mode="auto"})
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = zext %0 : i6
  %3 = zext %1 : i6
  %4 = mul %2, %3 : i6
  output "y" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = zext %0 : i6
# CHECK-NEXT:   %3 = zext %1 : i6
# CHECK-NEXT:   %4 = mul %2, %3 : i6
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
