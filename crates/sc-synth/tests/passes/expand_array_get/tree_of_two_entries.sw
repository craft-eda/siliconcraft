# RUN: word(expand_array_get)
# MUTATE: expand_array_get.swap_leaves
sc.word 1
module "top" {
  %0 = input "e0" : i3
  %1 = input "e1" : i3
  %2 = array_create %0, %1 : !array<2 x i3>
  %3 = input "i" : i1
  %4 = array_get %2, %3 : i3 anchor 0
  output "o" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i3
# CHECK-NEXT:   %1 = input "e1" : i3
# CHECK-NEXT:   %2 = input "i" : i1
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT:   %3 = mux %2, %1, %0 : i3
# CHECK-NEXT: }
