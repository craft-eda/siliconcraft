# RUN: word(csa_merge)
# MUTATE: csa_merge.const_other_extension
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i8
  %3 = sext %0 : i4
  %4 = sext %1 : i4
  %5 = const 0xf : i4
  %6 = add %3, %4 : i4
  %7 = add %6, %5 : i4
  %8 = sext %7 : i8
  %9 = add %8, %2 : i8
  output "y" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "c" : i8
# CHECK-NEXT:   %3 = const 0xf : i4
# CHECK-NEXT:   %4 = macc add %0 sext, add %1 sext, add %3 sext, add %2 : i8
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
