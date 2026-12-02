# RUN: word(canonicalize)
# MUTATE: fold.onehot_pair_swap
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "s" : i1
  %3 = not %2 : i1
  %4 = concat %3, %2 : i2
  %5 = onehot_mux %4, %0, %1 : i4
  output "o0" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "s" : i1
# CHECK-NEXT:   output "o0" %3
# CHECK-NEXT:   %3 = mux %2, %0, %1 : i4
# CHECK-NEXT: }
