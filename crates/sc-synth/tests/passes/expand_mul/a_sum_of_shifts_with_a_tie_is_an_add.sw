# RUN: word(expand_mul)
# MUTATE: expand_mul.flip_choice
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = const 0x5 : i4
  %2 = mul %0, %1 : i4
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "y" %3
# CHECK-NEXT:   %1 = const 0x2 : i4
# CHECK-NEXT:   %2 = shl %0, %1 : i4
# CHECK-NEXT:   %3 = add %0, %2 : i4
# CHECK-NEXT: }
