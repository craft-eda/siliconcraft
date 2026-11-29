# RUN: word(canonicalise)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "s" : i1
  %2 = dontcare : i4
  %3 = mux %1, %0, %2 : i4
  output "o0" %3
  output "o1" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = dontcare : i4
# CHECK-NEXT:   %3 = mux %1, %0, %2 : i4
# CHECK-NEXT:   output "o0" %3
# CHECK-NEXT:   output "o1" %2
# CHECK-NEXT: }
