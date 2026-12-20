# RUN: word(expand_mul)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = const 0x4 : i4
  %2 = mul %1, %0 : i4
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT:   %1 = const 0x2 : i4
# CHECK-NEXT:   %2 = shl %0, %1 : i4
# CHECK-NEXT: }
