# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i1
  %1 = input "b" : i1
  %2 = and %0, %1 : i1
  %3 = and %0, %1 : i1
  %4 = xor %0, %1 : i1
  %5 = xor %0, %1 : i1
  output "x" %2
  output "y" %3
  output "p" %4
  output "q" %5
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %3 = and %1, %2
# CHECK-NEXT:   %4 = xor %1, %2
# CHECK-NEXT:   output "x" 0 %3
# CHECK-NEXT:   output "y" 0 %3
# CHECK-NEXT:   output "p" 0 %4
# CHECK-NEXT:   output "q" 0 %4
# CHECK-NEXT: }
