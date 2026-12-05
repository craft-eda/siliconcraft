# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "c" : i4
  %1 = input "a" : i3
  %2 = input "b" : i3
  %3 = macc add %0, sub %1 mul %2 sext : i4
  output "y" %3
}
# MUTATE: lower.macc_sign_dropped
# MUTATE: lower.macc_baugh_wooley_sign_positive
# MUTATE: lower.macc_sub_pow_noop
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 %30
# CHECK:   output "y" 1 %46
# CHECK:   output "y" 2 %51
# CHECK:   output "y" 3 ~%56
# CHECK: }
