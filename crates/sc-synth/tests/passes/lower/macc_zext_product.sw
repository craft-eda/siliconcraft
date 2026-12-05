# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i4
  %3 = macc add %0 mul %1 zext, add %2 : i4
  output "y" %3
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 %17
# CHECK:   output "y" 1 %20
# CHECK:   output "y" 2 ~%25
# CHECK:   output "y" 3 ~%30
# CHECK: }
