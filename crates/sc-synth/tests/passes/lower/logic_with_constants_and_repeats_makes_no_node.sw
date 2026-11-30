# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = const 0x3 : i2
  %2 = const 0x0 : i2
  %3 = and %0, %1 : i2
  %4 = or %0, %2 : i2
  %5 = xor %0, %0 : i2
  output "x" %3
  output "y" %4
  output "z" %5
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   output "x" 0 %1
# CHECK-NEXT:   output "x" 1 %2
# CHECK-NEXT:   output "y" 0 %1
# CHECK-NEXT:   output "y" 1 %2
# CHECK-NEXT:   output "z" 0 %0
# CHECK-NEXT:   output "z" 1 %0
# CHECK-NEXT: }
