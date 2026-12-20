# RUN: word(expand_mul)
# MUTATE: expand_mul.flip_choice
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = const 0x3 : i8
  %2 = mul %0, %1 : i8
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = const 0x3 : i8
# CHECK-NEXT:   %2 = mul %0, %1 : i8
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT: }
