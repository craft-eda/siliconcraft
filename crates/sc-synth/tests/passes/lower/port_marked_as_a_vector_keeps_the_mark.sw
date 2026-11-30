# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" vector : i1
  %1 = input "b" : i1
  %2 = input "w" : i2
  output "y" vector %0
  output "z" %1
  output "v" %2
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0 vector
# CHECK-NEXT:   %2 = input "b" 0
# CHECK-NEXT:   %3 = input "w" 0
# CHECK-NEXT:   %4 = input "w" 1
# CHECK-NEXT:   output "y" 0 vector %1
# CHECK-NEXT:   output "z" 0 %2
# CHECK-NEXT:   output "v" 0 %3
# CHECK-NEXT:   output "v" 1 %4
# CHECK-NEXT: }
