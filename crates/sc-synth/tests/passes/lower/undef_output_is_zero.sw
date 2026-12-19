# RUN: word(refine_undef,lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = undef : i4 anchor 0
  %2 = undef : i2 anchor 1
  %3 = xor %0, %1 : i4
  output "x" %3
  output "d" %2
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "a" 3
# CHECK-NEXT:   output "x" 0 %1
# CHECK-NEXT:   output "x" 1 %2
# CHECK-NEXT:   output "x" 2 %3
# CHECK-NEXT:   output "x" 3 %4
# CHECK-NEXT:   output "d" 0 %0
# CHECK-NEXT:   output "d" 1 %0
# CHECK-NEXT: }
