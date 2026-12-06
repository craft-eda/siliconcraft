# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i10
  %3 = zext %0 : i7
  %4 = zext %1 : i7
  %5 = mul %3, %4 : i7
  %6 = zext %5 : i10
  %7 = add %6, %2 : i10
  output "y" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i10
# CHECK-NEXT:   %3 = zext %0 : i7
# CHECK-NEXT:   %4 = zext %1 : i7
# CHECK-NEXT:   %5 = mul %3, %4 : i7
# CHECK-NEXT:   %6 = zext %5 : i10
# CHECK-NEXT:   %7 = add %6, %2 : i10
# CHECK-NEXT:   output "y" %7
# CHECK-NEXT: }
