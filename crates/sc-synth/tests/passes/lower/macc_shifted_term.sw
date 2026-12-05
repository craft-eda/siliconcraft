# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i3
  %2 = input "c" : i4
  %3 = macc add %0 shl 1, add %1 zext shl 2, sub %2 shl 1 : i4
  output "y" %3
}
# MUTATE: lower.macc_shift_ignored
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 %0
# CHECK:   output "y" 1 %12
# CHECK:   output "y" 2 %25
# CHECK:   output "y" 3 ~%30
# CHECK: }
