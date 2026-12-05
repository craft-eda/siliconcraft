# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x7 : i4
  %3 = macc add %0 mul %2, add %1 : i4
  output "y" %3
}
# MUTATE: lower.macc_csd_sign_flipped
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 %9
# CHECK:   output "y" 1 %21
# CHECK:   output "y" 2 %26
# CHECK:   output "y" 3 %31
# CHECK: }
