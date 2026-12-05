# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i4
  %3 = const 0x3 : i4
  %4 = macc add %0 mul %1 sext, sub %2 shl 1, add %0 sext shl 1, sub %3 : i4
  output "y" %4
}
# MUTATE: lower.macc_sign_dropped
# MUTATE: lower.macc_baugh_wooley_sign_positive
# MUTATE: lower.macc_shift_ignored
# MUTATE: lower.macc_constant_dropped
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 ~%11
# CHECK:   output "y" 1 %54
# CHECK:   output "y" 2 ~%59
# CHECK:   output "y" 3 ~%64
# CHECK: }
