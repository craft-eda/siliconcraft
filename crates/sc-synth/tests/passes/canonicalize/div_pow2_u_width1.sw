# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i1
  %1 = const 0x1 : i1
  %2 = divu %0, %1 : i1
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i1
# CHECK-NEXT:   output "y" %0
# CHECK-NEXT: }
