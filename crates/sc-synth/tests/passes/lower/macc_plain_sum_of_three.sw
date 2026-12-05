# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = macc add %0, add %1, add %2 : i4
  output "y" %3
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 %30
# CHECK:   output "y" 1 %33
# CHECK:   output "y" 2 %38
# CHECK:   output "y" 3 %43
# CHECK: }
