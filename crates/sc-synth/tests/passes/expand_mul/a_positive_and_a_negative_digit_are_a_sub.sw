# RUN: word(expand_mul)
# MUTATE: expand_mul.sub_as_add
# MUTATE: expand_mul.keep_tree
sc.word 1
module "top" {
  %0 = input "a" : i5
  %1 = const 0x3 : i5
  %2 = mul %0, %1 : i5
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i5
# CHECK-NEXT:   output "y" %3
# CHECK-NEXT:   %1 = const 0x2 : i5
# CHECK-NEXT:   %2 = shl %0, %1 : i5
# CHECK-NEXT:   %3 = sub %2, %0 : i5
# CHECK-NEXT: }
