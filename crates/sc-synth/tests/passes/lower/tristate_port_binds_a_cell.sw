# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "en" : i1
  %1 = input "a" : i2
  %2 = input "b" : i2
  %3 = tristate %0, %1 : i2
  %4 = concat %3, %2 : i4
  output "y" %3
  output "z" %4
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   tri "y" 0 en %1 data %2
# CHECK-NEXT:   tri "y" 1 en %1 data %3
# CHECK-NEXT:   output "z" 0 %4
# CHECK-NEXT:   output "z" 1 %5
# CHECK-NEXT:   tri "z" 2 en %1 data %2
# CHECK-NEXT:   tri "z" 3 en %1 data %3
# CHECK-NEXT: }
