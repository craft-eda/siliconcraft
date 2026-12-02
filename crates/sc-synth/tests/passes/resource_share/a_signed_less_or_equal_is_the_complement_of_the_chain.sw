# RUN: word(resource_share)
# MUTATE: resource_share.signed_no_negate
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = icmp ult %0, %1 : i1
  %3 = icmp sge %0, %1 : i1
  output "o_u" %2
  output "o_s" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o_u" %2
# CHECK-NEXT:   output "o_s" %6
# CHECK-NEXT:   %2 = icmp ult %0, %1 : i1
# CHECK-NEXT:   %3 = extract %0, 3 : i1
# CHECK-NEXT:   %4 = extract %1, 3 : i1
# CHECK-NEXT:   %5 = xor %2, %3, %4 : i1
# CHECK-NEXT:   %6 = not %5 : i1
# CHECK-NEXT: }
