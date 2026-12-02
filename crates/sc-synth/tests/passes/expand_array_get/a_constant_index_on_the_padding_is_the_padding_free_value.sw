# RUN: word(expand_array_get)
# MUTATE: expand_array_get.swap_leaves
sc.word 1
module "top" {
  %0 = input "e0" : i2
  %1 = input "e1" : i2
  %2 = input "e2" : i2
  %3 = array_create %0, %1, %2 : !array<3 x i2>
  %4 = const 0x3 : i2
  %5 = array_get %3, %4 : i2 anchor 0
  output "o" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i2
# CHECK-NEXT:   %1 = input "e1" : i2
# CHECK-NEXT:   %2 = input "e2" : i2
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT:   %3 = undef : i2 anchor 0 pad 0
# CHECK-NEXT: }
