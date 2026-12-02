# RUN: word(width_reduce)
# MUTATE: facts.sext_known
sc.word 1
module "top" {
  %0 = const 0x2 : i2
  %1 = sext %0 : i4
  output "o" %1
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT:   %0 = const 0xe : i4
# CHECK-NEXT: }
