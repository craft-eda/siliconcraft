# RUN: word(resource_share)
# MUTATE: resource_share.signed_ignores_tag
sc.word 1
dp_region #0 "p"
dp_region #1 "q"
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = icmp ult %0, %1 : i1 #0
  %3 = icmp slt %0, %1 : i1 #1
  output "o_u" %2
  output "o_s" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: dp_region #1 "q"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = icmp ult %0, %1 : i1 #0
# CHECK-NEXT:   %3 = icmp slt %0, %1 : i1 #1
# CHECK-NEXT:   output "o_u" %2
# CHECK-NEXT:   output "o_s" %3
# CHECK-NEXT: }
