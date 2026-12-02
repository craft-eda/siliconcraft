# RUN: word(gvn)
# MUTATE: gvn.unsorted_operands
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = and %0, %1 : i3
  %3 = and %1, %0 : i3
  output "x" %2
  output "y" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = and %0, %1 : i3
# CHECK-NEXT:   output "x" %2
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT: }
