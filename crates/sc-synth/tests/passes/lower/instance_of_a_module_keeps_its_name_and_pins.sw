# RUN: word(lower)
sc.word 1
module "leaf" {
  %0 = input "a" : i2
  %1 = input "b" : i1
  %2 = not %0 : i2
  %3 = xor %0, %0 : i2
  output "x" %2
  output "y" %3
  output "z" %1
}
module "top" {
  %0 = input "p" : i2
  %1 = input "q" : i1
  %2, %3, %4 = inst "leaf" "u0" (%0, %1) : i2, i2, i1
  output "r" %2
  output "s" %4
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "leaf" {
# CHECK:   output "x" 0 ~%1
# CHECK-NEXT:   output "x" 1 ~%2
# CHECK-NEXT:   output "y" 0 %0
# CHECK-NEXT:   output "y" 1 %0
# CHECK-NEXT:   output "z" 0 %3
# CHECK-NEXT: }
# CHECK-NEXT: module "top" {
# CHECK:   %4, %5, %6, %7, %8 = inst "leaf" "u0" (%1, %2, %3)
# CHECK-NEXT:   output "r" 0 %4
# CHECK-NEXT:   output "r" 1 %5
# CHECK-NEXT:   output "s" 0 %8
# CHECK-NEXT: }
