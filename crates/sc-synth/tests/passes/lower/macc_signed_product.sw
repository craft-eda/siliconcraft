# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i3
  %2 = input "c" : i3
  %3 = macc add %0, add %1 mul %2 sext : i4
  output "y" %3
}
# MUTATE: lower.macc_baugh_wooley_sign_positive
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   output "y" 0 %36
# CHECK:   output "y" 1 %39
# CHECK:   output "y" 2 ~%44
# CHECK:   output "y" 3 ~%49
# CHECK: }
