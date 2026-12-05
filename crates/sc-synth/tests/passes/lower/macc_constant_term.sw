# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x5 : i4
  %3 = macc add %0, add %1, sub %2 : i4
  output "y" %3
}
# MUTATE: lower.macc_sub_pow_noop
# MUTATE: lower.macc_constant_dropped
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 ~%9
# CHECK:   output "y" 1 ~%18
# CHECK:   output "y" 2 %23
# CHECK:   output "y" 3 %28
# CHECK: }
