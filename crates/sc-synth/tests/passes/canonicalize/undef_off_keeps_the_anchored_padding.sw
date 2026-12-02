# RUN: word(canonicalize{undef=false})
# MUTATE: fold.undef_on
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "s" : i1
  %2 = undef : i4 anchor 7 pad 1
  %3 = mux %1, %0, %2 : i4
  output "o0" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = undef : i4 anchor 7 pad 1
# CHECK-NEXT:   %3 = mux %1, %0, %2 : i4
# CHECK-NEXT:   output "o0" %3
# CHECK-NEXT: }
