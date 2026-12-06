# RUN: word(csa_merge)
# MUTATE: csa_merge.two_readers
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i10
  %3 = zext %0 : i8
  %4 = zext %1 : i8
  %5 = mul %3, %4 : i8
  %6 = zext %5 : i10
  %7 = add %6, %2 : i10
  output "y" %7
  output "p" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i10
# CHECK-NEXT:   %3 = zext %0 : i8
# CHECK-NEXT:   %4 = zext %1 : i8
# CHECK-NEXT:   %5 = mul %3, %4 : i8
# CHECK-NEXT:   %6 = zext %5 : i10
# CHECK-NEXT:   %7 = add %6, %2 : i10
# CHECK-NEXT:   output "y" %7
# CHECK-NEXT:   output "p" %5
# CHECK-NEXT: }
