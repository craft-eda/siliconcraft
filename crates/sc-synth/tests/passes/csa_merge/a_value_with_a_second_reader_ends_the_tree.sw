# RUN: word(csa_merge)
# MUTATE: csa_merge.two_readers
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = add %0, %1 : i4
  %5 = add %4, %2 : i4
  %6 = add %5, %3 : i4
  %7 = xor %5, %3 : i4
  output "y" %6
  output "z" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = macc add %0, add %1, add %2 : i4
# CHECK-NEXT:   %5 = add %4, %3 : i4
# CHECK-NEXT:   %6 = xor %4, %3 : i4
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT:   output "z" %6
# CHECK-NEXT: }
