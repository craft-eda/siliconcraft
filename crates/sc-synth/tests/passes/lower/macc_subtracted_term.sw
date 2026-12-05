# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i3
  %2 = input "c" : i4
  %3 = macc add %0, sub %1 zext, sub %2 mul %0 : i4
  output "y" %3
}
# MUTATE: lower.macc_sub_pow_noop
# MUTATE: lower.macc_sign_dropped
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 %58
# CHECK:   output "y" 1 ~%61
# CHECK:   output "y" 2 %66
# CHECK:   output "y" 3 %71
# CHECK: }
