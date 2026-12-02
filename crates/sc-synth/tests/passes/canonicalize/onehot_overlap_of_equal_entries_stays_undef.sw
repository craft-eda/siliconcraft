# RUN: word(canonicalize)
# MUTATE: fold.onehot_same_unproved
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "s" : i1
  %3 = input "t" : i1
  %4 = input "u" : i1
  %5 = concat %4, %3, %2 : i3
  %6 = onehot_mux %5, %0, %1, %0 : i4
  output "o0" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "s" : i1
# CHECK-NEXT:   %3 = input "t" : i1
# CHECK-NEXT:   %4 = input "u" : i1
# CHECK-NEXT:   %5 = concat %4, %3, %2 : i3
# CHECK-NEXT:   %6 = onehot_mux %5, %0, %1, %0 : i4
# CHECK-NEXT:   output "o0" %6
# CHECK-NEXT: }
