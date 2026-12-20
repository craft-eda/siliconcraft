# RUN: word(expand_mul)
# MUTATE: expand_mul.drop_tag
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "a" : i4
  %1 = const 0x4 : i4
  %2 = mul %0, %1 : i4 #0
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT:   %1 = const 0x2 : i4
# CHECK-NEXT:   %2 = shl %0, %1 : i4 #0
# CHECK-NEXT: }
