# RUN: word(csa_merge)
# MUTATE: csa_merge.sign_flip
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = sub %0, %1 : i4
  %4 = neg %2 : i4
  %5 = sub %3, %4 : i4
  output "y" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = macc add %0, sub %1, add %2 : i4
# CHECK-NEXT:   output "y" %3
# CHECK-NEXT: }
