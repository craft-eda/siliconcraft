# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = mul %0, %1 : i4
  %3 = neg %2 : i4
  output "y" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = macc sub %0 mul %1 : i4
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT: }
