# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i8
  %3 = input "d" : i8
  %4 = sext %0 : i4
  %5 = sext %1 : i4
  %6 = mul %4, %5 : i4
  %7 = sext %6 : i8
  %8 = add %7, %2 : i8
  %9 = add %8, %3 : i8
  output "y" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "c" : i8
# CHECK-NEXT:   %3 = input "d" : i8
# CHECK-NEXT:   %4 = macc add %0 mul %1 sext, add %2, add %3 : i8
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
